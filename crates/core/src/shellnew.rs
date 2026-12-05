//! 「新增 ▸」子選單：系統登錄的 ShellNew 項目（HKCR\.ext\ShellNew 或 .ext\<ProgID>\ShellNew）。
//! 讀登錄檔的部分在 app（Windows），這裡只做整理、排序、取名與建立檔案，方便測試。
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum NewKind {
    Folder,
    /// 捷徑（.lnk）：由 FastFM 自己的對話框建立
    Shortcut,
    /// 空檔案（NullFile）
    Null,
    /// 複製範本（FileName）：絕對路徑，或在範本資料夾裡找
    Template(String),
    /// 寫入固定內容（Data），例如空的 zip
    Data(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewItem {
    /// 副檔名（含點，小寫）；資料夾為空字串
    pub ext: String,
    /// 選單上的名稱（ShellNew\MenuText，沒有就用系統類型名稱，例如「文字文件」）
    pub name: String,
    /// 新檔案的主檔名（ShellNew\ItemName，沒有就「新增」＋類型名稱）
    pub file_base: String,
    pub kind: NewKind,
}

/// 從登錄檔讀到的一筆原始資料
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RawEntry {
    pub ext: String,
    pub type_name: String,
    pub null_file: bool,
    pub file_name: Option<String>,
    pub data: Option<Vec<u8>>,
    pub command: Option<String>,
    pub menu_text: Option<String>,
    pub item_name: Option<String>,
}

/// 檔案總管只在「媒體櫃」裡顯示的類型
const HIDDEN: &[&str] = &[".library-ms"];

/// 整理成選單：資料夾、捷徑排最前，其他依 `classes`（檔案總管快取的 Discardable\PostSetup\ShellNew\Classes 清單）
/// 的順序；沒有快取就依副檔名排序。只有 Command（要執行外部程式）的項目不列。
pub fn build(raw: Vec<RawEntry>, classes: Option<&[String]>) -> Vec<NewItem> {
    let mut out = vec![NewItem { ext: String::new(), name: "資料夾".into(), file_base: "新增資料夾".into(), kind: NewKind::Folder }];
    let mut has_lnk = false;
    let mut rest: Vec<(usize, NewItem)> = vec![];
    for r in raw {
        let ext = r.ext.to_lowercase();
        if !ext.starts_with('.') || HIDDEN.contains(&ext.as_str()) {
            continue;
        }
        let order = match classes {
            Some(c) => match c.iter().position(|x| x.eq_ignore_ascii_case(&ext)) {
                Some(i) => i,
                None => continue, // 檔案總管也不會列
            },
            None => 0,
        };
        if ext == ".lnk" {
            has_lnk = true;
            continue;
        }
        // 檔案總管的優先順序：Data → FileName → NullFile（Command 需要執行外部程式，這裡不支援）
        let kind = if let Some(d) = r.data {
            NewKind::Data(d)
        } else if let Some(f) = r.file_name.filter(|f| !f.trim().is_empty()) {
            NewKind::Template(f)
        } else if r.null_file {
            NewKind::Null
        } else {
            continue;
        };
        let tname = if r.type_name.trim().is_empty() { format!("{} 檔案", ext[1..].to_uppercase()) } else { r.type_name.trim().to_string() };
        let name = r.menu_text.filter(|m| !m.trim().is_empty()).map(|m| m.replace('&', "").trim().to_string()).unwrap_or_else(|| tname.clone());
        let file_base = r.item_name.filter(|m| !m.trim().is_empty() && !m.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])).map(|m| m.trim().to_string()).unwrap_or_else(|| default_base(&name));
        if rest.iter().any(|(_, it)| it.ext == ext) {
            continue;
        }
        rest.push((order, NewItem { ext, name, file_base, kind }));
    }
    // 檔案總管永遠有「捷徑」
    let _ = has_lnk;
    out.push(NewItem { ext: ".lnk".into(), name: "捷徑".into(), file_base: "新增捷徑".into(), kind: NewKind::Shortcut });
    rest.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.ext.cmp(&b.1.ext)));
    out.extend(rest.into_iter().map(|x| x.1));
    out
}

/// 新檔案的預設主檔名：「新增文字文件」「新增 Microsoft Word 文件」
pub fn default_base(type_name: &str) -> String {
    let t = type_name.trim();
    let sep = if t.chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false) { " " } else { "" };
    format!("新增{}{}", sep, t)
}

pub fn default_name(type_name: &str, ext: &str) -> String {
    format!("{}{}", default_base(type_name), ext)
}

/// 找範本檔：絕對路徑直接用，否則依序在範本資料夾裡找
pub fn resolve_template(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let n = name.trim().trim_matches('"');
    let p = Path::new(n);
    if p.is_absolute() || n.contains(":\\") {
        return p.is_file().then(|| p.to_path_buf());
    }
    dirs.iter().map(|d| d.join(n)).find(|c| c.is_file())
}

/// 在 dir 建立新檔案（名稱衝突自動加 (2)），回傳 (完整路徑, 是否因找不到範本而改建空檔案)。
/// 資料夾、捷徑不在這裡處理。Office 等程式能直接開啟 0 位元組的檔案，所以範本不見時退回空檔案。
pub fn create(dir: &Path, item: &NewItem, template_dirs: &[PathBuf]) -> Result<(PathBuf, bool), String> {
    let target = crate::fsops::unique_target(dir, &format!("{}{}", item.file_base, item.ext));
    let mut fallback = false;
    match &item.kind {
        NewKind::Null => std::fs::OpenOptions::new().write(true).create_new(true).open(&target).map(|_| ()).map_err(|e| e.to_string())?,
        NewKind::Data(d) => {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&target).map_err(|e| e.to_string())?;
            f.write_all(d).map_err(|e| e.to_string())?;
        }
        NewKind::Template(t) => match resolve_template(t, template_dirs) {
            Some(src) => {
                std::fs::copy(&src, &target).map_err(|e| e.to_string())?;
            }
            None => {
                fallback = true;
                std::fs::OpenOptions::new().write(true).create_new(true).open(&target).map(|_| ()).map_err(|e| e.to_string())?
            }
        },
        NewKind::Folder | NewKind::Shortcut => return Err("這個項目不能直接建立".into()),
    }
    Ok((target, fallback))
}

/// 登錄檔的 REG_SZ Data 值：檔案總管把字串原樣寫入（這裡用 UTF-8）
pub fn data_from_string(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

/// 封裝 App（Store 版記事本、小畫家、Python…）在 AppxManifest.xml 宣告的「新增」項目：
/// `<uap:FileType uap4:ShellNewFileName="Assets\\New.txt" uap4:ShellNewDisplayName="ms-resource:…">.txt</uap:FileType>`
/// 回傳 (副檔名, 套件內的範本檔, 顯示名稱)
pub fn parse_manifest_shellnew(xml: &str) -> Vec<(String, String, Option<String>)> {
    let mut out = vec![];
    let mut rest = xml;
    while let Some(i) = rest.find("ShellNewFileName=") {
        let tag_start = rest[..i].rfind('<').unwrap_or(0);
        let after = &rest[i..];
        let Some(gt) = after.find('>') else { break };
        let attrs = &rest[tag_start..i + gt];
        let body_and_more = &after[gt + 1..];
        let ext = body_and_more.split('<').next().unwrap_or("").trim().to_lowercase();
        let attr = |name: &str| -> Option<String> {
            let k = format!("{}=", name);
            let j = attrs.find(&k)?;
            let v = &attrs[j + k.len()..];
            let q = v.chars().next()?;
            if q != '"' && q != '\'' {
                return None;
            }
            let v = &v[1..];
            v.find(q).map(|e| v[..e].to_string())
        };
        if let Some(file) = attr("ShellNewFileName") {
            if ext.starts_with('.') && !out.iter().any(|(e, _, _): &(String, String, Option<String>)| *e == ext) {
                out.push((ext, file, attr("ShellNewDisplayName").filter(|d| !d.trim().is_empty())));
            }
        }
        rest = &rest[i + gt..];
    }
    out
}

/// "ms-resource:Resources/X" → SHLoadIndirectString 可用的 "@{套件全名?ms-resource://套件名/Resources/X}"
pub fn ms_resource_ref(package_full_name: &str, res: &str) -> Option<String> {
    let r = res.trim().strip_prefix("ms-resource:")?;
    let name = package_full_name.split('_').next()?;
    let path = if r.starts_with("//") { format!("ms-resource:{}", r) } else { format!("ms-resource://{}/{}", name, r.trim_start_matches('/')) };
    Some(format!("@{{{}?{}}}", package_full_name, path))
}

#[cfg(test)]
mod tests {
    #[test]
    fn packaged_manifest() {
        let xml = r#"<Extensions><uap:Extension Category="windows.fileTypeAssociation"><uap:FileTypeAssociation Name="bmp"><uap:SupportedFileTypes>
<uap:FileType>.dib</uap:FileType>
<uap:FileType uap4:ShellNewFileName="Assets\NewBitmapImage.bmp" uap4:ShellNewDisplayName="ms-resource:Resources/ShellNewDisplayName_Bmp">.bmp</uap:FileType>
<uap:FileType ContentType="text/x-python" uap4:ShellNewFileName='templates\template.py'>.PY</uap:FileType>
</uap:SupportedFileTypes></uap:FileTypeAssociation></uap:Extension></Extensions>"#;
        let v = super::parse_manifest_shellnew(xml);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0], (".bmp".into(), "Assets\\NewBitmapImage.bmp".into(), Some("ms-resource:Resources/ShellNewDisplayName_Bmp".into())));
        assert_eq!(v[1], (".py".into(), "templates\\template.py".into(), None));
        assert_eq!(
            super::ms_resource_ref("Microsoft.Paint_11.2609.441.0_x64__8wekyb3d8bbwe", "ms-resource:Resources/ShellNewDisplayName_Bmp").unwrap(),
            "@{Microsoft.Paint_11.2609.441.0_x64__8wekyb3d8bbwe?ms-resource://Microsoft.Paint/Resources/ShellNewDisplayName_Bmp}"
        );
        assert!(super::ms_resource_ref("x_1", "Plain").is_none());
    }

    use super::*;

    fn raw(ext: &str, name: &str) -> RawEntry {
        RawEntry { ext: ext.into(), type_name: name.into(), null_file: true, ..Default::default() }
    }

    #[test]
    fn order_matches_explorer_classes_list() {
        // 使用者的 Win11：資料夾、捷徑、點陣圖、Word、PowerPoint、Python、文字文件、Excel、壓縮資料夾
        let zip = RawEntry { ext: ".zip".into(), type_name: "壓縮的 (zipped) 資料夾".into(), data: Some(vec![0x50, 0x4b, 5, 6]), ..Default::default() };
        let docx = RawEntry { ext: ".docx".into(), type_name: "Microsoft Word 文件".into(), file_name: Some("C:\\Office\\winword.docx".into()), ..Default::default() };
        let raws = vec![raw(".txt", "文字文件"), zip, raw(".bmp", "點陣圖影像"), docx, raw(".pptx", "Microsoft PowerPoint 簡報"), raw(".py", "Python 來源檔案"), raw(".xlsx", "Microsoft Excel 工作表"), RawEntry { ext: ".lnk".into(), command: Some("rundll32 appwiz.cpl,NewLinkHere %1".into()), ..Default::default() }, raw(".contact", "連絡人"), raw(".library-ms", "媒體櫃")];
        let classes: Vec<String> = ["Folder", ".lnk", ".bmp", ".docx", ".pptx", ".py", ".txt", ".xlsx", ".zip"].iter().map(|s| s.to_string()).collect();
        let v = build(raws.clone(), Some(&classes));
        let names: Vec<&str> = v.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["資料夾", "捷徑", "點陣圖影像", "Microsoft Word 文件", "Microsoft PowerPoint 簡報", "Python 來源檔案", "文字文件", "Microsoft Excel 工作表", "壓縮的 (zipped) 資料夾"]);
        assert_eq!(v[1].kind, NewKind::Shortcut);
        assert!(matches!(v[8].kind, NewKind::Data(_)));
        assert!(matches!(v[3].kind, NewKind::Template(_)));
        // 沒有快取清單：依副檔名排序，媒體櫃不列，連絡人會列
        let v = build(raws, None);
        let exts: Vec<&str> = v.iter().map(|i| i.ext.as_str()).collect();
        assert_eq!(exts, ["", ".lnk", ".bmp", ".contact", ".docx", ".pptx", ".py", ".txt", ".xlsx", ".zip"]);
    }

    #[test]
    fn skips_command_only_and_empty() {
        let v = build(vec![RawEntry { ext: ".x".into(), command: Some("x.exe %1".into()), ..Default::default() }, RawEntry { ext: ".y".into(), ..Default::default() }, raw("noext", "n")], None);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].kind, NewKind::Folder);
        assert_eq!(v[1].kind, NewKind::Shortcut);
        let v = build(vec![raw(".abc", "")], None);
        assert_eq!(v[2].name, "ABC 檔案");
        assert_eq!(v[2].file_base, "新增 ABC 檔案");
        // MenuText／ItemName 優先
        let v = build(vec![RawEntry { menu_text: Some("&PowerPoint 簡報".into()), item_name: Some("新增簡報".into()), ..raw(".pptx", "Microsoft PowerPoint 簡報") }], None);
        assert_eq!((v[2].name.as_str(), v[2].file_base.as_str()), ("PowerPoint 簡報", "新增簡報"));
        // 封裝 App 只有顯示名稱（小畫家的 .bmp 類型名稱是「BMP 檔案」）→ 檔名用顯示名稱
        let v = build(vec![RawEntry { menu_text: Some("點陣圖影像".into()), file_name: Some("C:\\x.bmp".into()), ..raw(".bmp", "BMP 檔案") }], None);
        assert_eq!(v[2].file_base, "新增點陣圖影像");
    }

    #[test]
    fn names() {
        assert_eq!(default_name("文字文件", ".txt"), "新增文字文件.txt");
        assert_eq!(default_name("Microsoft Word 文件", ".docx"), "新增 Microsoft Word 文件.docx");
    }

    #[test]
    fn create_each_kind_with_unique_names() {
        let d = tempfile::tempdir().unwrap();
        let tpl = tempfile::tempdir().unwrap();
        std::fs::write(tpl.path().join("t.docx"), b"PK-template").unwrap();
        let txt = NewItem { ext: ".txt".into(), name: "文字文件".into(), file_base: "新增文字文件".into(), kind: NewKind::Null };
        let a = create(d.path(), &txt, &[]).unwrap().0;
        assert_eq!(a.file_name().unwrap(), "新增文字文件.txt");
        assert_eq!(std::fs::metadata(&a).unwrap().len(), 0);
        let b = create(d.path(), &txt, &[]).unwrap().0;
        assert_eq!(b.file_name().unwrap(), "新增文字文件 (2).txt");
        let zip = NewItem { ext: ".zip".into(), name: "壓縮的 (zipped) 資料夾".into(), file_base: "新增壓縮的 (zipped) 資料夾".into(), kind: NewKind::Data(vec![0x50, 0x4b, 5, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]) };
        let z = create(d.path(), &zip, &[]).unwrap().0;
        assert_eq!(std::fs::read(&z).unwrap().len(), 22);
        assert!(crate::archive::ZipIndex::open(&z).is_ok(), "空 zip 要能被開啟");
        let doc = NewItem { ext: ".docx".into(), name: "Microsoft Word 文件".into(), file_base: default_base("Microsoft Word 文件"), kind: NewKind::Template("t.docx".into()) };
        let (w, fb) = create(d.path(), &doc, &[tpl.path().join("nope"), tpl.path().to_path_buf()]).unwrap();
        assert!(!fb);
        assert_eq!(w.file_name().unwrap(), "新增 Microsoft Word 文件.docx");
        assert_eq!(std::fs::read(&w).unwrap(), b"PK-template");
        let abs = NewItem { kind: NewKind::Template(tpl.path().join("t.docx").display().to_string()), ..doc.clone() };
        assert!(create(d.path(), &abs, &[]).is_ok());
        let missing = NewItem { kind: NewKind::Template("missing.docx".into()), ..doc };
        let (m, fb) = create(d.path(), &missing, &[tpl.path().to_path_buf()]).unwrap();
        assert!(fb && std::fs::metadata(&m).unwrap().len() == 0);
        assert!(create(d.path(), &NewItem { ext: String::new(), name: "資料夾".into(), file_base: "x".into(), kind: NewKind::Folder }, &[]).is_err());
    }
}
