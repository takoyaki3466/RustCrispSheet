//! 画像の展開（Q5）。描く画像の置き場と、ファイルに入れられる形への直し。

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

use gpui::{App, Image, ImageFormat, RenderImage, SvgRenderer, Window};
use rust_crisp_sheet_core::figure::{Picture, PictureKind};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, GetHGlobalFromStream};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, IStream,
    STREAM_SEEK_SET,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::GUID;

#[derive(Clone)]
pub enum Shown {
    /// 裏で展開している。
    Waiting,
    Ready(Arc<RenderImage>),
    /// 壊れていて、見せられない。
    Broken,
}

type Entry = (Weak<[u8]>, Shown);

thread_local! {
    /// 展開した画像。元のバイト列が消えたら、片付ける。
    static SHOWN: RefCell<HashMap<usize, Entry>> = RefCell::default();
}

fn key(picture: &Picture) -> usize {
    picture.bytes.as_ptr() as usize
}

/// 画像を展開する。大きい画像では時間がかかる。
pub fn decode(picture: &Picture, svg: SvgRenderer) -> Shown {
    let format = match picture.kind {
        PictureKind::Png => ImageFormat::Png,
        PictureKind::Jpeg => ImageFormat::Jpeg,
    };
    match Image::from_bytes(format, picture.bytes.to_vec()).to_image_data(svg) {
        Ok(image) => Shown::Ready(image),
        Err(_) => Shown::Broken,
    }
}

/// 展開してあれば返す。まだなら `None`。
pub fn find(picture: &Picture) -> Option<Shown> {
    SHOWN.with_borrow(|shown| shown.get(&key(picture)).map(|(_, shown)| shown.clone()))
}

pub fn keep(picture: &Picture, now: Shown) {
    let weak = Arc::downgrade(&picture.bytes);
    SHOWN.with_borrow_mut(|shown| shown.insert(key(picture), (weak, now)));
}

/// 展開が終わるまで待って返す。印刷に使う。
pub fn wait(picture: &Picture, cx: &App) -> Shown {
    match find(picture) {
        Some(shown @ (Shown::Ready(_) | Shown::Broken)) => shown,
        _ => {
            let shown = decode(picture, cx.svg_renderer());
            keep(picture, shown.clone());
            shown
        }
    }
}

/// `wanted` にない画像を片付ける。
pub fn forget_others(wanted: &[&Picture], window: &mut Window, cx: &mut App) {
    let keys: Vec<usize> = wanted.iter().map(|picture| key(picture)).collect();
    let mut gone = Vec::new();
    SHOWN.with_borrow_mut(|shown| {
        shown.retain(|key, (_, now)| {
            let stays = keys.contains(key);
            if let (false, Shown::Ready(image)) = (stays, now) {
                gone.push(image.clone());
            }
            stays
        });
    });
    for image in gone {
        cx.drop_image(image, Some(&mut *window));
    }
}

/// ブックに入れる画像にする。PNG と JPEG 以外の画像と、向きの印のある写真は、PNG に直す。
pub fn import(bytes: Vec<u8>) -> Result<Picture, String> {
    let turn = if bytes.starts_with(&[0xFF, 0xD8]) { orientation(&bytes) } else { 1 };
    match Picture::new(bytes.as_slice()) {
        Ok(picture) if turn == 1 => Ok(picture),
        // 大きすぎるものは、直しても入らない。
        Err(error) if rust_crisp_sheet_core::figure::is_known(&bytes) => Err(error),
        _ => {
            let made = |kind| {
                convert(&bytes, turn, kind).map_err(|_| {
                    "この画像は読めません。PNG か JPEG の画像を選んでください".to_owned()
                })
            };
            let png = Picture::new(made(&GUID_ContainerFormatPng)?);
            // 写真は、PNG にすると大きくなりすぎることがある。
            png.or_else(|_| Picture::new(made(&GUID_ContainerFormatJpeg)?))
        }
    }
}

/// 写真に付いた向き（1〜8）。Excel は印を見ないので、入れる前に回しておく。
fn orientation(bytes: &[u8]) -> u16 {
    let read = || -> Option<u16> {
        let mut at = 2;
        loop {
            if *bytes.get(at)? != 0xFF {
                return None;
            }
            let (mark, size) = (*bytes.get(at + 1)?, bytes.get(at + 2..at + 4)?);
            let size = usize::from(u16::from_be_bytes(size.try_into().ok()?));
            let body = bytes.get(at + 4..at + 2 + size)?;
            if mark == 0xE1 && body.starts_with(b"Exif\0\0") {
                return exif_orientation(&body[6..]);
            }
            if mark == 0xDA {
                return None;
            }
            at += 2 + size;
        }
    };
    read().filter(|turn| (1..=8).contains(turn)).unwrap_or(1)
}

fn exif_orientation(body: &[u8]) -> Option<u16> {
    let little = body.starts_with(b"II");
    let small = |at: usize| -> Option<u16> {
        let two = body.get(at..at + 2)?.try_into().ok()?;
        Some(if little { u16::from_le_bytes(two) } else { u16::from_be_bytes(two) })
    };
    let four: [u8; 4] = body.get(4..8)?.try_into().ok()?;
    let start = if little { u32::from_le_bytes(four) } else { u32::from_be_bytes(four) } as usize;
    let count = usize::from(small(start)?);
    (0..count)
        .map(|index| start + 2 + index * 12)
        .find(|at| small(*at) == Some(0x112))
        .and_then(|at| small(at + 8))
}

/// Windows の画像の部品で読み、向きを直して `kind` の形にする。
fn convert(bytes: &[u8], turn: u16, kind: &GUID) -> windows::core::Result<Vec<u8>> {
    // 左右を裏返してから、回す。
    let both = |turn: WICBitmapTransformOptions| {
        WICBitmapTransformOptions(turn.0 | WICBitmapTransformFlipHorizontal.0)
    };
    let turn = match turn {
        2 => WICBitmapTransformFlipHorizontal,
        3 => WICBitmapTransformRotate180,
        4 => WICBitmapTransformFlipVertical,
        5 => both(WICBitmapTransformRotate270),
        6 => WICBitmapTransformRotate90,
        7 => both(WICBitmapTransformRotate90),
        8 => WICBitmapTransformRotate270,
        _ => WICBitmapTransformRotate0,
    };
    // SAFETY: 渡すものは、どれも呼び出しの間ずっと生きている。受け取ったメモリは、錠をかけて写す。
    unsafe {
        // 裏のスレッドでも使えるようにする。もう始めてあれば、何も変わらない。
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let source: IStream =
            SHCreateMemStream(Some(bytes)).ok_or_else(windows::core::Error::empty)?;
        let decoder = factory.CreateDecoderFromStream(
            &source,
            std::ptr::null(),
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height)?;
        if u64::from(width) * u64::from(height) > 120_000_000 {
            return Err(windows::core::Error::empty());
        }
        let turned = factory.CreateBitmapFlipRotator()?;
        // 回すには、全体を先に展開しておく必要がある。
        let whole = factory.CreateBitmapFromSource(&frame, WICBitmapCacheOnLoad)?;
        turned.Initialize(&whole, turn)?;
        let out = CreateStreamOnHGlobal(Default::default(), true)?;
        let encoder = factory.CreateEncoder(kind, std::ptr::null())?;
        encoder.Initialize(&out, WICBitmapEncoderNoCache)?;
        let mut page = None;
        encoder.CreateNewFrame(&mut page, std::ptr::null_mut())?;
        let page = page.ok_or_else(windows::core::Error::empty)?;
        page.Initialize(None)?;
        page.WriteSource(&turned, std::ptr::null())?;
        page.Commit()?;
        encoder.Commit()?;
        out.Seek(0, STREAM_SEEK_SET, None)?;
        let memory = GetHGlobalFromStream(&out)?;
        let mut end = 0;
        out.Seek(0, windows::Win32::System::Com::STREAM_SEEK_END, Some(&mut end))?;
        let start = GlobalLock(memory);
        if start.is_null() {
            return Err(windows::core::Error::from_thread());
        }
        let size = (end as usize).min(GlobalSize(memory));
        let made = std::slice::from_raw_parts(start.cast::<u8>(), size).to_vec();
        let _ = GlobalUnlock(memory);
        Ok(made)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2×1 の BMP（左が赤、右が青）。
    fn bmp() -> Vec<u8> {
        let mut bytes = b"BM".to_vec();
        bytes.extend(62u32.to_le_bytes());
        bytes.extend([0; 4]);
        bytes.extend(54u32.to_le_bytes());
        for value in [40u32, 2, 1, 1 | 24 << 16, 0, 8, 0, 0, 0, 0] {
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend([0, 0, 255, 255, 0, 0, 0, 0]);
        bytes
    }

    #[test]
    fn other_formats_and_turned_photos_become_png() {
        let picture = import(bmp()).unwrap();
        assert_eq!((picture.kind, picture.pixels()), (PictureKind::Png, (2, 1)));
        let turned = Picture::new(convert(&bmp(), 6, &GUID_ContainerFormatPng).unwrap()).unwrap();
        assert_eq!(turned.pixels(), (1, 2));
        assert!(import(b"not a picture".to_vec()).is_err());
        // 左が赤の横長の絵は、5 では赤が上、7 では赤が下になる。
        for (turn, red) in [(5, 0), (7, 1), (6, 0), (8, 1)] {
            let picture =
                Picture::new(convert(&bmp(), turn, &GUID_ContainerFormatPng).unwrap()).unwrap();
            let Shown::Ready(image) = decode(&picture, SvgRenderer::new(Arc::new(()))) else {
                panic!("展開できない");
            };
            let bytes = image.as_bytes(0).unwrap();
            assert_eq!(bytes[red * 4..red * 4 + 3], [0, 0, 255], "{turn}");
        }
    }

    #[test]
    fn the_turn_mark_of_a_photo_is_read() {
        let mut exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0".to_vec();
        let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE1];
        bytes.extend((exif.len() as u16 + 2).to_be_bytes());
        bytes.append(&mut exif);
        assert_eq!(orientation(&bytes), 6);
        assert_eq!(orientation(&[0xFF, 0xD8, 0xFF, 0xDA, 0, 2]), 1);
        assert_eq!(orientation(&[0xFF, 0xD8, 0xFF]), 1);
    }
}
