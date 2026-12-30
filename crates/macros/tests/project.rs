//! `vbaProject.bin` を組み立てて、読み取りから流れ図まで通す。

use std::io::{Cursor, Write};

use rust_crisp_sheet_macros::{Error, ModuleKind, NodeKind, Project, read};

/// 圧縮せずに入れる形で、コードを包む。
fn packed(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![1];
    for chunk in bytes.chunks(4096) {
        if chunk.len() == 4096 {
            out.extend(0x3FFF_u16.to_le_bytes());
            out.extend(chunk);
            continue;
        }
        // 8 文字ごとに、印の 0 を付ける。
        let body: Vec<u8> = chunk
            .chunks(8)
            .flat_map(|part| std::iter::once(0).chain(part.iter().copied()))
            .collect();
        // 1つの塊に入りきらないほど増えることはない（テストのコードは短い）。
        out.extend((0xB000_u16 | (body.len() as u16 - 1)).to_le_bytes());
        out.extend(body);
    }
    out
}

fn record(id: u16, data: &[u8]) -> Vec<u8> {
    let mut out = id.to_le_bytes().to_vec();
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

fn sjis(text: &str) -> Vec<u8> {
    encoding_rs::SHIFT_JIS.encode(text).0.into_owned()
}

const OPEN: &str = "CMG=\"0705D8E3D8EDDBF1DBF1DBF1DBF1\"\r\nDPB=\"0E0CD1ECDFF4E7F5E7F5E7\"\r\n";

fn project(modules: &[(&str, bool, &str)], protection: &str) -> Vec<u8> {
    let mut dir = record(0x0003, &932_u16.to_le_bytes());
    // 版の記録は、書かれた大きさ（4）より 2 バイト長い。
    dir.extend([0x09, 0, 4, 0, 0, 0, 1, 0, 0, 0, 2, 0]);
    let mut settings = String::from("ID=\"{0}\"\r\nDocument=ThisWorkbook/&H00000000\r\n");
    settings.push_str(protection);
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    file.create_storage("/VBA").unwrap();
    for (name, standard, code) in modules {
        dir.extend(record(0x0019, &sjis(name)));
        dir.extend(record(0x001A, &sjis(name)));
        dir.extend(record(0x0031, &3_u32.to_le_bytes()));
        dir.extend(record(if *standard { 0x0021 } else { 0x0022 }, &[]));
        dir.extend(record(0x002B, &[]));
        let code = format!("Attribute VB_Name = \"{name}\"\r\n{}", code.replace('\n', "\r\n"));
        let mut stream = file.create_stream(format!("/VBA/{name}")).unwrap();
        stream.write_all(b"xyz").unwrap();
        stream.write_all(&packed(&sjis(&code))).unwrap();
    }
    dir.extend(record(0x0010, &[]));
    file.create_stream("/VBA/dir").unwrap().write_all(&packed(&dir)).unwrap();
    file.create_stream("/PROJECT").unwrap().write_all(&sjis(&settings)).unwrap();
    file.flush().unwrap();
    file.into_inner().into_inner()
}

/// Excel でも開けるように、決まりの記録をすべて入れたもの。
fn full_project(modules: &[(&str, bool, &str)]) -> Vec<u8> {
    let wide = |text: &str| text.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
    let number = |n: u32| n.to_le_bytes();
    let mut dir = Vec::new();
    for (id, data) in [
        (0x0001, &number(3)[..]),
        (0x0002, &number(0x0411)),
        (0x0014, &number(0x0411)),
        (0x0003, &932_u16.to_le_bytes()),
        (0x0004, b"VBAProject"),
        (0x0005, b""),
        (0x0040, b""),
        (0x0006, b""),
        (0x003D, b""),
        (0x0007, &number(0)),
        (0x0008, &number(0)),
    ] {
        dir.extend(record(id, data));
    }
    dir.extend([0x09, 0, 4, 0, 0, 0, 1, 0, 0, 0, 2, 0]);
    dir.extend(record(0x000C, b""));
    dir.extend(record(0x003C, b""));
    dir.extend(record(0x000F, &(modules.len() as u16).to_le_bytes()));
    dir.extend(record(0x0013, &0xFFFF_u16.to_le_bytes()));
    let mut settings = String::from("ID=\"{00000000-0000-0000-0000-000000000000}\"\r\n");
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    file.create_storage("/VBA").unwrap();
    for (name, standard, code) in modules {
        for (id, data) in [
            (0x0019, sjis(name)),
            (0x0047, wide(name)),
            (0x001A, sjis(name)),
            (0x0032, wide(name)),
            (0x001C, Vec::new()),
            (0x0048, Vec::new()),
            (0x0031, number(0).to_vec()),
            (0x001E, number(0).to_vec()),
            (0x002C, 0xFFFF_u16.to_le_bytes().to_vec()),
            (if *standard { 0x0021 } else { 0x0022 }, Vec::new()),
            (0x002B, Vec::new()),
        ] {
            dir.extend(record(id, &data));
        }
        let hidden = if *standard {
            settings.push_str(&format!("Module={name}\r\n"));
            String::new()
        } else {
            settings.push_str(&format!("Document={name}/&H00000000\r\n"));
            let class = if *name == "ThisWorkbook" { "00020819" } else { "00020820" };
            format!(
                "Attribute VB_Base = \"0{{{class}-0000-0000-C000-000000000046}}\"\r\n\
                 Attribute VB_GlobalNameSpace = False\r\nAttribute VB_Creatable = False\r\n\
                 Attribute VB_PredeclaredId = True\r\nAttribute VB_Exposed = True\r\n\
                 Attribute VB_TemplateDerived = False\r\nAttribute VB_Customizable = True\r\n"
            )
        };
        let code = code.replace('\n', "\r\n");
        let code = format!("Attribute VB_Name = \"{name}\"\r\n{hidden}{code}\r\n");
        let mut stream = file.create_stream(format!("/VBA/{name}")).unwrap();
        stream.write_all(&packed(&sjis(&code))).unwrap();
    }
    dir.extend(record(0x0010, &[]));
    settings.push_str(
        "Name=\"VBAProject\"\r\nHelpContextID=\"0\"\r\nVersionCompatible32=\"393222000\"\r\n",
    );
    settings.push_str(OPEN);
    settings.push_str(
        "GC=\"1517CAF1D6F9D7F9D706\"\r\n\r\n[Host Extender Info]\r\n\
        &H00000001={3832D640-CF90-11CF-8E43-00A0C911005A};VBE;&H00000000\r\n",
    );
    file.create_stream("/VBA/dir").unwrap().write_all(&packed(&dir)).unwrap();
    let version = [0xCC, 0x61, 0xFF, 0xFF, 0, 0, 0];
    file.create_stream("/VBA/_VBA_PROJECT").unwrap().write_all(&version).unwrap();
    file.create_stream("/PROJECT").unwrap().write_all(&sjis(&settings)).unwrap();
    file.flush().unwrap();
    file.into_inner().into_inner()
}

/// 画面のテストと見本に使う、マクロの入れ物を作り直す。
#[test]
#[ignore = "見本を作り直すときだけ動かす"]
fn write_the_sample() {
    let code = std::fs::read_to_string("tests/data/sample.bas").unwrap();
    let code = code.replace("\r\n", "\n");
    let bytes = full_project(&[
        ("ThisWorkbook", false, ""),
        ("Sheet1", false, ""),
        ("集計用", true, &code),
    ]);
    read(&bytes).unwrap();
    std::fs::write("tests/data/vbaProject.bin", bytes).unwrap();
}

/// 壊れたコードや、わざと膨らませたコードでも、すぐに終わり、説明が膨らまない。
#[test]
fn swollen_code_ends_quickly() {
    let sub = |body: String| format!("Sub a()\n{body}\nEnd Sub\n");
    let twins = "With .Range(.Cells(1, 1), .Cells(2, 2))\n".repeat(39) + &"End With\n".repeat(39);
    for code in [
        sub("With .Font\n".repeat(20_000)),
        sub(twins),
        sub(format!("x = {}a", "a & ".repeat(100_000))),
        sub(format!("x = a{}", ".a".repeat(100_000))),
        sub(format!("x = 1{}2", " ".repeat(2_000_000))),
        sub(format!("Select Case {}\n{}End Select", "a".repeat(30_000), "Case 1\n".repeat(20_000))),
        sub(format!("Select Case {}\n{}End Select", "a".repeat(1_900), "Case 1\n".repeat(20_000))),
        sub("R ".repeat(500_000)),
        sub("#".repeat(500_000)),
    ] {
        let start = std::time::Instant::now();
        let project = Project::from_code("m", &code);
        let procedure = &project.modules[0].procedures[0];
        let said: usize = procedure.story.iter().map(|story| story.text.len()).sum();
        assert!(said <= 100_000 + code.lines().count() * 320, "{said}: {}", &code[..40]);
        assert!(start.elapsed().as_secs() < 10, "{:?}: {}", start.elapsed(), &code[..40]);
    }
}

#[test]
fn details_are_not_lost_in_the_story() {
    let code = "Const S = \"a,b\", T = 1\ny = Tax(x) + 100\nz = Tax(x)\nz = m.Tax(x)\n";
    let code = format!("Sub a()\n{code}End Sub\nFunction Tax(x)\nEnd Function\n");
    let project = Project::from_code("m", &code);
    let story = &project.modules[0].procedures[0].story;
    let said: Vec<_> = story.iter().map(|story| story.text.as_str()).collect();
    assert_eq!(
        said,
        [
            "決まった値 S、T を用意する",
            "手続き「Tax」を使って計算し、結果を y に入れる",
            "手続き「Tax」を呼び出し、結果を z に入れる",
            "手続き「Tax」を呼び出し、結果を z に入れる",
        ]
    );
}

const CODE: &str = "Option Explicit
Private 件数 As Long

' 売上を合計する
Public Sub 集計()
    Dim i As Long
    On Error GoTo 失敗
    For i = 2 To 10
        If Cells(i, 1).Value = \"\" Then Exit For
        件数 = 件数 + 1
        ActiveSheet.Shapes.AddShape 1, 2, 3
    Next i
    記録する 件数
    Exit Sub
失敗:
    MsgBox \"失敗しました\"
End Sub

Function 倍(x)
    倍 = x * 2
End Function";

#[test]
fn a_project_is_read_and_explained() {
    let log = "Sub 記録する(n)\nRange(\"A1\").Value = n\nEnd Sub";
    let bytes = project(&[("標準", true, CODE), ("ThisWorkbook", false, log)], OPEN);
    let found = read(&bytes).unwrap();
    let kinds: Vec<_> = found.modules.iter().map(|m| (m.name.as_str(), m.kind)).collect();
    assert_eq!(kinds, [("標準", ModuleKind::Standard), ("ThisWorkbook", ModuleKind::Document)]);
    let module = &found.modules[0];
    assert_eq!(module.lines[0], "Option Explicit");
    let names: Vec<&str> = module.procedures.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["集計", "倍"]);

    let sum = &module.procedures[0];
    assert_eq!(module.lines[*sum.lines.start()], "Public Sub 集計()");
    let story: Vec<String> = sum
        .story
        .iter()
        .map(|s| format!("{}{}{}", "  ".repeat(s.depth), s.text, if s.known { "" } else { " ?" }))
        .collect();
    assert_eq!(
        story,
        [
            "使う変数 i を用意する",
            "この後にエラーが起きたら、「失敗」へ移る",
            "i を 2 から 10 まで 1 ずつ増やしながらくり返す",
            "  i 行目、1 列目のセルの値が空か",
            "    くり返しをやめる",
            "  件数を 1 増やす",
            "  ActiveSheet.Shapes.AddShape 1, 2, 3 ?",
            "手続き「記録する」を呼び出す",
            "手続きを終わる",
            "目印「失敗」",
            "「失敗しました」を画面に表示する",
        ]
    );
    let chart = sum.chart().unwrap();
    let call = chart.nodes.iter().find(|n| n.kind == NodeKind::Call).unwrap();
    assert_eq!(call.calls.as_deref(), Some("記録する"));
    assert!(module.lines[*call.lines.start()].contains("記録する 件数"));
    let svg = chart.to_svg();
    assert!(svg.contains("件数を 1 増やす") && !svg.contains("Attribute"));
}

#[test]
fn protected_projects_do_not_show_their_code() {
    let locked = OPEN.replace("0705D8E3D8EDDBF1DBF1DBF1DBF1", "0705D8E3D8EDDBF1DBF1DBF1DBF0");
    for protection in [locked.as_str(), "", "CMG=\"0705D8E3D8EDDBF1DBF1DBF1DBF1\"\r\n"] {
        let bytes = project(&[("標準", true, CODE)], protection);
        assert_eq!(read(&bytes).unwrap_err(), Error::Protected, "{protection}");
    }
}

#[test]
fn broken_projects_never_crash() {
    let good = project(&[("標準", true, CODE)], OPEN);
    for end in (0..good.len()).step_by(97) {
        let _ = read(&good[..end]);
    }
    let mut seed = 11_u32;
    let mut dice = |sides: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % sides
    };
    for _ in 0..3000 {
        let mut bad = good.clone();
        for _ in 0..=dice(4) {
            let at = dice(bad.len());
            bad[at] = dice(256) as u8;
        }
        if let Ok(found) = read(&bad) {
            for procedure in found.modules.iter().flat_map(|m| &m.procedures) {
                let _ = procedure.chart().map(|chart| chart.to_svg());
            }
        }
    }
}

/// 行を入れ替えたり消したりしても、止まらない。
#[test]
fn scrambled_code_never_crashes() {
    let lines: Vec<&str> = CODE
        .lines()
        .chain([
            "Select Case x",
            "Case 1 To 3, Is > 5",
            "Case Else",
            "End Select",
            "Do",
            "Loop While a",
        ])
        .chain([
            "If a Then b Else If c Then d: e",
            "Else",
            "End If",
            "Next i, j",
            "With .x",
            "End With",
            "x = \"",
            "#If a Then",
            "10",
            "_",
            " _",
        ])
        .collect();
    let mut seed = 5_u32;
    let mut dice = |sides: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % sides
    };
    for _ in 0..3000 {
        let mut code = "Sub a()\n".to_owned();
        for _ in 0..dice(14) {
            let line = lines[dice(lines.len())];
            let cut = line.char_indices().map(|(at, _)| at).nth(dice(30)).unwrap_or(line.len());
            code.push_str(if dice(4) == 0 { &line[..cut] } else { line });
            code.push('\n');
        }
        code.push_str("End Sub");
        for procedure in &Project::from_code("M", &code).modules[0].procedures {
            assert!(procedure.chart().is_some() || procedure.trouble.is_some());
        }
    }
    let deep = format!("Sub a()\n{}{}End Sub", "Do\n".repeat(5000), "Loop\n".repeat(5000));
    assert!(Project::from_code("M", &deep).modules[0].procedures[0].trouble.is_some());
}
