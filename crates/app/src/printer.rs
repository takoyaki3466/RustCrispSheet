//! プリンターと PDF への出力（Q1）。記録した命令を GDI で描く。画面のスレッドでは使わない。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use gpui::{Bounds, Hsla, Pixels, Point, RenderImage, Rgba};
use windows::Win32::Foundation::{COLORREF, POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Printing::{
    ClosePrinter, DocumentPropertiesW, EnumPrintersW, GetDefaultPrinterW, OpenPrinterW,
    PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_HANDLE, PRINTER_INFO_4W,
};
use windows::Win32::Storage::Xps::{
    AbortDoc, DC_COPIES, DOCINFOW, DeviceCapabilitiesW, EndDoc, EndPage, StartDocW, StartPage,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

use crate::pen::{Drawing, Mark, Shape, Text};

/// Windows に付いている、PDF を作るプリンター。
pub const PDF_PRINTER: &str = "Microsoft Print to PDF";

/// 使えるプリンター。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Printers {
    /// 紙のプリンター。PDF を作るものは含めない。
    pub names: Vec<String>,
    /// いつも使うプリンター。
    pub usual: Option<String>,
    pub pdf: bool,
}

/// プリンターを調べる。ネットワークの先を待つことがある。
pub fn printers() -> Result<Printers, String> {
    let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
    let (mut needed, mut count) = (0u32, 0u32);
    // SAFETY: 要る大きさを先に聞き、その大きさの入れ物に受け取る。
    let mut names: Vec<String> = unsafe {
        let _ = EnumPrintersW(flags, PCWSTR::null(), 4, None, &mut needed, &mut count);
        // 構造体を読むので、8バイトの境目にそろえる。
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        if needed > 0 {
            let bytes =
                std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), needed as usize);
            EnumPrintersW(flags, PCWSTR::null(), 4, Some(bytes), &mut needed, &mut count)
                .map_err(|error| format!("プリンターを調べられません（{}）", error.message()))?;
        }
        let list = buffer.as_ptr().cast::<PRINTER_INFO_4W>();
        (0..count as usize)
            .filter_map(|index| (*list.add(index)).pPrinterName.to_string().ok())
            .collect()
    };
    let pdf = names.iter().any(|name| name == PDF_PRINTER);
    names.retain(|name| name != PDF_PRINTER);
    names.sort();
    // SAFETY: 大きさを先に聞いてから受け取る。
    let usual = unsafe {
        let mut length = 0;
        let _ = GetDefaultPrinterW(None, &mut length);
        let mut text = vec![0u16; length as usize + 1];
        GetDefaultPrinterW(Some(PWSTR(text.as_mut_ptr())), &mut length)
            .as_bool()
            .then(|| String::from_utf16_lossy(&text[..(length as usize).saturating_sub(1)]))
    };
    Ok(Printers { usual: usual.filter(|name| names.contains(name)), names, pdf })
}

/// 印刷の頼み方。
#[derive(Clone, Debug)]
pub struct Order {
    pub printer: String,
    /// PDF などを書き出すファイル。紙に刷るときは `None`。
    pub output: Option<PathBuf>,
    pub title: String,
    pub copies: u32,
}

/// 1枚の紙。
#[derive(Clone)]
pub struct Sheet {
    pub drawing: Drawing,
    pub paper: u32,
    pub landscape: bool,
}

/// 届いた紙を順に印刷する。送り側が閉じたら終わる。刷った枚数を返す。
pub fn print(
    order: &Order,
    sheets: &Receiver<Sheet>,
    cancel: &AtomicBool,
) -> Result<usize, String> {
    let Some(output) = &order.output else { return print_to(order, None, sheets, cancel) };
    // 途中で失敗しても、前のファイルを失わないように、書き終えてから入れ替える。
    let name = output.file_name().unwrap_or_default().to_string_lossy();
    let part = output.with_file_name(format!("~{name}.{}.tmp", std::process::id()));
    let done = print_to(order, Some(&part), sheets, cancel).and_then(|count| {
        wait_for(&part, cancel)?;
        std::fs::rename(&part, output)
            .map_err(|error| format!("PDF を保存できません（{error}）"))?;
        Ok(count)
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// 書き出しは Windows が後から進めるので、ファイルの終わりが書かれるまで待つ。
fn wait_for(path: &Path, cancel: &AtomicBool) -> Result<(), String> {
    let mut since = Instant::now();
    let mut before = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.to_owned());
        }
        let bytes = std::fs::read(path).unwrap_or_default();
        let end = &bytes[bytes.len().saturating_sub(1024)..];
        if end.windows(5).any(|part| part == b"%%EOF") {
            return Ok(());
        }
        if bytes.len() != before {
            (since, before) = (Instant::now(), bytes.len());
        } else if since.elapsed() > Duration::from_secs(60) {
            return Err("PDF の書き出しが終わりません".to_owned());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub const CANCELLED: &str = "印刷を取りやめました";

fn print_to(
    order: &Order,
    output: Option<&Path>,
    sheets: &Receiver<Sheet>,
    cancel: &AtomicBool,
) -> Result<usize, String> {
    let mut settings = DeviceSettings::open(&order.printer)?;
    let receive = || loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.to_owned());
        }
        match sheets.recv_timeout(Duration::from_millis(100)) {
            Ok(sheet) => return Ok(Some(sheet)),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(None),
        }
    };
    let Some(first) = receive()? else { return Ok(0) };
    // 部数をプリンターに任せられなければ、同じ紙を繰り返し送る。
    let by_device = order.copies <= settings.most_copies();
    settings.set(&first, if by_device { order.copies } else { 1 });
    let device = Device::open(&order.printer, &settings)?;
    let (title, path) = (HSTRING::from(&order.title), output.map(HSTRING::from));
    let info = DOCINFOW {
        cbSize: size_of::<DOCINFOW>() as i32,
        lpszDocName: PCWSTR(title.as_ptr()),
        lpszOutput: path.as_ref().map_or(PCWSTR::null(), |path| PCWSTR(path.as_ptr())),
        ..Default::default()
    };
    // SAFETY: 文字列は、呼び出しの間ずっと生きている。
    if unsafe { StartDocW(device.dc, &info) } <= 0 {
        return Err(
            "印刷を始められません。プリンターの状態と、保存する場所を確かめてください".into()
        );
    }
    let mut job = Job { device: &device, open: true };
    let mut fonts = HashMap::new();
    let mut now = (first.paper, first.landscape);
    let mut count = 0;
    let mut kept = Vec::new();
    let mut page = |sheet: &Sheet, settings: &mut DeviceSettings| {
        if now != (sheet.paper, sheet.landscape) {
            settings.set(sheet, if by_device { order.copies } else { 1 });
            // SAFETY: ページの外で、同じ大きさの設定を渡す。
            unsafe { ResetDCW(device.dc, settings.get()) };
            now = (sheet.paper, sheet.landscape);
        }
        count += 1;
        device.page(&sheet.drawing, &mut fonts)
    };
    let mut next = Some(first);
    while let Some(sheet) = next {
        page(&sheet, &mut settings)?;
        if !by_device && order.copies > 1 {
            kept.push(sheet);
        }
        next = receive()?;
    }
    for _ in 1..if by_device { 1 } else { order.copies } {
        for sheet in &kept {
            if cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED.to_owned());
            }
            page(sheet, &mut settings)?;
        }
    }
    job.finish()?;
    Ok(count)
}

/// プリンターごとの設定。後ろに、プリンター独自の分が続く。
struct DeviceSettings {
    buffer: Vec<u64>,
    printer: PRINTER_HANDLE,
    name: HSTRING,
}

impl DeviceSettings {
    fn open(name: &str) -> Result<Self, String> {
        let name = HSTRING::from(name);
        let mut printer = PRINTER_HANDLE::default();
        let failed = || "このプリンターを使えません".to_owned();
        // SAFETY: 開いたものは、`drop` で閉じる。大きさを聞いてから受け取る。
        unsafe {
            OpenPrinterW(&name, &mut printer, None).map_err(|_| failed())?;
            let size = DocumentPropertiesW(None, printer, &name, None, None, 0);
            let length = usize::try_from(size).unwrap_or(0).max(size_of::<DEVMODEW>());
            let mut made = Self { buffer: vec![0; length.div_ceil(8)], printer, name };
            let out = made.buffer.as_mut_ptr().cast();
            if size <= 0
                || DocumentPropertiesW(None, printer, &made.name, Some(out), None, DM_OUT_BUFFER.0)
                    < 0
            {
                return Err(failed());
            }
            Ok(made)
        }
    }

    fn get(&self) -> *const DEVMODEW {
        self.buffer.as_ptr().cast()
    }

    fn most_copies(&self) -> u32 {
        // SAFETY: 数だけを聞く。
        let most = unsafe {
            DeviceCapabilitiesW(&self.name, PCWSTR::null(), DC_COPIES, None, Some(self.get()))
        };
        most.max(1) as u32
    }

    fn set(&mut self, sheet: &Sheet, copies: u32) {
        let mode: *mut DEVMODEW = self.buffer.as_mut_ptr().cast();
        // SAFETY: 入れ物は、プリンターが答えた大きさで、その中身が入っている。
        unsafe {
            let own = &mut (*mode).Anonymous1.Anonymous1;
            own.dmOrientation = if sheet.landscape { 2 } else { 1 };
            own.dmPaperSize = sheet.paper as i16;
            own.dmCopies = copies as i16;
            (*mode).dmCollate = DMCOLLATE_TRUE;
            (*mode).dmFields |= DM_ORIENTATION | DM_PAPERSIZE | DM_COPIES | DM_COLLATE;
            // 独自の分も、合わせて直してもらう。
            let both = DM_IN_BUFFER.0 | DM_OUT_BUFFER.0;
            DocumentPropertiesW(None, self.printer, &self.name, Some(mode), Some(mode), both);
        }
    }
}

impl Drop for DeviceSettings {
    fn drop(&mut self) {
        // SAFETY: 自分で開いたもの。
        let _ = unsafe { ClosePrinter(self.printer) };
    }
}

/// 印刷の途中で抜けたら、取りやめる。
struct Job<'a> {
    device: &'a Device,
    open: bool,
}

impl Job<'_> {
    fn finish(&mut self) -> Result<(), String> {
        self.open = false;
        // SAFETY: 始めた印刷を終える。
        if unsafe { EndDoc(self.device.dc) } <= 0 {
            return Err("印刷を終えられませんでした".to_owned());
        }
        Ok(())
    }
}

impl Drop for Job<'_> {
    fn drop(&mut self) {
        if self.open {
            // SAFETY: 始めた印刷を取りやめる。
            unsafe { AbortDoc(self.device.dc) };
        }
    }
}

/// 使い終わったら消す、GDI の部品。
struct Owned(HGDIOBJ);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: 自分で作り、もう選ばれていないもの。
        let _ = unsafe { DeleteObject(self.0) };
    }
}

type Fonts = HashMap<(String, i32, i32, [bool; 3]), Owned>;

struct Device {
    dc: HDC,
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: 自分で作ったもの。
        let _ = unsafe { DeleteDC(self.dc) };
    }
}

/// 画面の色を、紙の白に重ねた色にする。
fn ink(color: Hsla) -> COLORREF {
    let color = Rgba::from(color);
    let part = |value: f32| ((value * color.a + 1. - color.a).clamp(0., 1.) * 255.).round() as u32;
    COLORREF(part(color.r) | part(color.g) << 8 | part(color.b) << 16)
}

/// 1ページの、長さの変換。
struct Scale {
    ratio: (f32, f32),
    /// 紙の端から、印刷できる所までの長さ（点）。
    offset: (i32, i32),
}

impl Scale {
    fn at(&self, at: Point<Pixels>) -> POINT {
        POINT {
            x: (at.x.as_f32() * self.ratio.0).round() as i32 - self.offset.0,
            y: (at.y.as_f32() * self.ratio.1).round() as i32 - self.offset.1,
        }
    }

    /// 細い線が消えないように、1点は残す。
    fn area(&self, bounds: Bounds<Pixels>) -> RECT {
        let (first, last) = (self.at(bounds.origin), self.at(bounds.bottom_right()));
        RECT {
            left: first.x,
            top: first.y,
            right: last.x.max(first.x + 1),
            bottom: last.y.max(first.y + 1),
        }
    }
}

impl Device {
    fn open(name: &str, settings: &DeviceSettings) -> Result<Self, String> {
        let name = HSTRING::from(name);
        // SAFETY: 設定は、呼び出しの間ずっと生きている。
        let dc = unsafe { CreateDCW(PCWSTR::null(), &name, PCWSTR::null(), Some(settings.get())) };
        if dc.is_invalid() {
            return Err("このプリンターを使えません".to_owned());
        }
        Ok(Self { dc })
    }

    fn page(&self, marks: &[Mark], fonts: &mut Fonts) -> Result<(), String> {
        // SAFETY: どの呼び出しも、自分の `dc` と、生きている値だけを渡す。
        unsafe {
            if StartPage(self.dc) <= 0 {
                return Err("紙を出せませんでした".to_owned());
            }
            let ask = |index| GetDeviceCaps(Some(self.dc), index);
            let scale = Scale {
                ratio: (ask(LOGPIXELSX) as f32 / 96., ask(LOGPIXELSY) as f32 / 96.),
                offset: (ask(PHYSICALOFFSETX), ask(PHYSICALOFFSETY)),
            };
            SetBkMode(self.dc, TRANSPARENT);
            SetTextAlign(self.dc, TA_LEFT | TA_TOP);
            SetPolyFillMode(self.dc, WINDING);
            for mark in marks {
                let saved = SaveDC(self.dc);
                if let Some(clip) = mark.clip {
                    let area = scale.area(clip);
                    IntersectClipRect(self.dc, area.left, area.top, area.right, area.bottom);
                }
                self.shape(&mark.shape, &scale, fonts);
                let _ = RestoreDC(self.dc, saved);
            }
            if EndPage(self.dc) <= 0 {
                return Err("紙を出せませんでした".to_owned());
            }
        }
        Ok(())
    }

    /// # Safety
    /// ページを始めた後に、選んだ部品を戻せる状態（`SaveDC`）で呼ぶ。
    unsafe fn shape(&self, shape: &Shape, scale: &Scale, fonts: &mut Fonts) {
        // SAFETY: 作った部品は、選択を外してから消す。
        unsafe {
            match shape {
                Shape::Fill(bounds, color) => {
                    let brush = CreateSolidBrush(ink(*color));
                    let _brush = Owned(brush.into());
                    FillRect(self.dc, &scale.area(*bounds), brush);
                }
                Shape::Polygon(points, color) => {
                    let brush = Owned(CreateSolidBrush(ink(*color)).into());
                    let before = SelectObject(self.dc, brush.0);
                    let pen = SelectObject(self.dc, GetStockObject(NULL_PEN));
                    let points: Vec<POINT> = points.iter().map(|at| scale.at(*at)).collect();
                    let _ = Polygon(self.dc, &points);
                    SelectObject(self.dc, pen);
                    SelectObject(self.dc, before);
                }
                Shape::Lines(runs, width, color) => {
                    let brush = LOGBRUSH { lbStyle: BS_SOLID, lbColor: ink(*color), lbHatch: 0 };
                    let width = (width * scale.ratio.0).round().max(1.) as u32;
                    let style = PS_GEOMETRIC | PS_SOLID | PS_ENDCAP_FLAT | PS_JOIN_ROUND;
                    let pen = Owned(ExtCreatePen(style, width, &brush, None).into());
                    let before = SelectObject(self.dc, pen.0);
                    for run in runs {
                        let points: Vec<POINT> = run.iter().map(|at| scale.at(*at)).collect();
                        let _ = Polyline(self.dc, &points);
                    }
                    SelectObject(self.dc, before);
                }
                Shape::Text(text) => self.text(text, scale, fonts),
                Shape::Image(seen, whole, image) => self.image(*seen, *whole, image, scale),
            }
        }
    }

    /// # Safety
    /// `shape` と同じ。
    unsafe fn image(
        &self,
        seen: Bounds<Pixels>,
        whole: Bounds<Pixels>,
        image: &RenderImage,
        scale: &Scale,
    ) {
        let Some(bytes) = image.as_bytes(0) else { return };
        let size = image.size(0);
        let (width, height) = (size.width.0, size.height.0);
        if width <= 0 || height <= 0 || bytes.len() < width as usize * height as usize * 4 {
            return;
        }
        // 高さを負にすると、上の行から並んだ点として読む。
        let header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
        let (seen, to) = (scale.area(seen), scale.area(whole));
        let place = (to.left, to.top, to.right - to.left, to.bottom - to.top);
        let clear = bytes.as_chunks::<4>().0.iter().any(|dot| dot[3] != 255);
        // SAFETY: 点の数だけのバイトがあることは、上で確かめた。作った部品は、選択を外してから消す。
        unsafe {
            IntersectClipRect(self.dc, seen.left, seen.top, seen.right, seen.bottom);
            if clear && self.blend(bytes, &info, place) {
                return;
            }
            // 透ける所を重ねられないプリンターでは、白い紙に置いた色にする。
            let flat: Vec<u8>;
            let bytes = if clear {
                let over = |value: u8, alpha: u8| {
                    ((u32::from(value) * u32::from(alpha) + 255 * (255 - u32::from(alpha))) / 255)
                        as u8
                };
                flat = bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|dot| {
                        [over(dot[0], dot[3]), over(dot[1], dot[3]), over(dot[2], dot[3]), 255]
                    })
                    .collect();
                flat.as_slice()
            } else {
                bytes
            };
            SetStretchBltMode(self.dc, HALFTONE);
            let data = Some(bytes.as_ptr().cast());
            let (x, y, w, h) = place;
            StretchDIBits(
                self.dc,
                x,
                y,
                w,
                h,
                0,
                0,
                width,
                height,
                data,
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
    }

    /// 透ける画像を重ねる。できなければ `false`。
    ///
    /// # Safety
    /// `bytes` は、`info` の大きさの点を持つ。
    unsafe fn blend(
        &self,
        bytes: &[u8],
        info: &BITMAPINFO,
        (x, y, w, h): (i32, i32, i32, i32),
    ) -> bool {
        let (width, height) = (info.bmiHeader.biWidth, -info.bmiHeader.biHeight);
        // SAFETY: 作った絵の大きさは `width * height * 4` で、その分だけ書く。
        unsafe {
            if GetDeviceCaps(Some(self.dc), SHADEBLENDCAPS) as u32 & SB_PIXEL_ALPHA == 0 {
                return false;
            }
            let memory = CreateCompatibleDC(Some(self.dc));
            let mut dots = std::ptr::null_mut();
            let made = CreateDIBSection(Some(memory), info, DIB_RGB_COLORS, &mut dots, None, 0);
            let Ok(bitmap) = made else {
                let _ = DeleteDC(memory);
                return false;
            };
            let bitmap = Owned(bitmap.into());
            let count = width as usize * height as usize * 4;
            let to = std::slice::from_raw_parts_mut(dots.cast::<u8>(), count);
            for (to, from) in to.as_chunks_mut::<4>().0.iter_mut().zip(bytes.as_chunks::<4>().0) {
                for part in 0..3 {
                    to[part] = (u32::from(from[part]) * u32::from(from[3]) / 255) as u8;
                }
                to[3] = from[3];
            }
            let before = SelectObject(memory, bitmap.0);
            let how = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let done = AlphaBlend(self.dc, x, y, w, h, memory, 0, 0, width, height, how);
            SelectObject(memory, before);
            drop(bitmap);
            let _ = DeleteDC(memory);
            done.as_bool()
        }
    }

    /// # Safety
    /// `shape` と同じ。
    unsafe fn text(&self, text: &Text, scale: &Scale, fonts: &mut Fonts) {
        let look = &text.look;
        let height = (look.size * scale.ratio.1).round().max(1.) as i32;
        let italic = look.font.style == gpui::FontStyle::Italic;
        let marks = [italic, look.underline, look.strikethrough];
        let weight = look.font.weight.0 as i32;
        let key = (look.font.family.to_string(), height, weight, marks);
        let letters: Vec<u16> = text.text.encode_utf16().collect();
        if letters.is_empty() {
            return;
        }
        // SAFETY: 書体は `fonts` が持ち続け、使った後は前の書体に戻す。
        unsafe {
            let font = fonts.entry(key).or_insert_with_key(|(family, height, weight, marks)| {
                let family = HSTRING::from(family);
                let on = |on: bool| u32::from(on);
                Owned(
                    CreateFontW(
                        -height,
                        0,
                        0,
                        0,
                        *weight,
                        on(marks[0]),
                        on(marks[1]),
                        on(marks[2]),
                        DEFAULT_CHARSET,
                        OUT_TT_PRECIS,
                        CLIP_DEFAULT_PRECIS,
                        DEFAULT_QUALITY,
                        0,
                        &family,
                    )
                    .into(),
                )
            });
            let before = SelectObject(self.dc, font.0);
            SetTextColor(self.dc, ink(look.color));
            let mut metrics = TEXTMETRICW::default();
            let _ = GetTextMetricsW(self.dc, &mut metrics);
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(self.dc, &letters, &mut size);
            // 画面で測った幅に合わせる。書体が違って大きくずれるときは、そのままにする。
            let wanted = text.width * scale.ratio.0;
            let gap = wanted - size.cx as f32;
            if gap.abs() < wanted * 0.15 {
                SetTextCharacterExtra(self.dc, (gap / letters.len() as f32).round() as i32);
            }
            let at = scale.at(text.origin);
            let room = (text.height * scale.ratio.1).round() as i32;
            let _ = TextOutW(self.dc, at.x, at.y + (room - metrics.tmHeight) / 2, &letters);
            SelectObject(self.dc, before);
        }
    }
}
