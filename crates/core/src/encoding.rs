//! 文字編碼偵測：BOM 優先（UTF-8 / UTF-16LE / UTF-16BE），其次合法 UTF-8，
//! 再來無 BOM 的 UTF-16 啟發式，最後用 chardetng 猜（以 .tw 為提示，Big5/CP950 優先）。
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8};

/// 解碼結果與編碼名稱（例如 "UTF-8"、"Big5"、"UTF-16LE"）。
pub fn decode(bytes: &[u8]) -> (String, &'static str) {
    if let Some((enc, bom)) = Encoding::for_bom(bytes) {
        let (s, _) = enc.decode_without_bom_handling(&bytes[bom..]);
        return (s.into_owned(), label(enc, true));
    }
    if let Some(enc) = utf16_guess(bytes) {
        let (s, _) = enc.decode_without_bom_handling(bytes);
        return (s.into_owned(), label(enc, false));
    }
    if is_utf8_prefix(bytes) {
        let s = String::from_utf8_lossy(bytes).into_owned();
        return (s, "UTF-8");
    }
    let mut det = chardetng::EncodingDetector::new();
    det.feed(bytes, true);
    let mut enc = det.guess(None, true);
    // 短文字容易被誤判成西歐單位元組編碼；台灣使用者優先嘗試 Big5（能無錯誤解碼才採用）
    let cjk = [encoding_rs::BIG5, encoding_rs::GBK, encoding_rs::GB18030, encoding_rs::SHIFT_JIS, encoding_rs::EUC_JP, encoding_rs::EUC_KR];
    if !cjk.contains(&enc) && bytes.iter().any(|b| *b >= 0x80) {
        let ok = |b: &[u8]| encoding_rs::BIG5.decode_without_bom_handling_and_without_replacement(b).is_some();
        if ok(bytes) || (bytes.len() > 1 && ok(&bytes[..bytes.len() - 1])) {
            enc = encoding_rs::BIG5;
        }
    }
    let (s, _) = enc.decode_without_bom_handling(bytes);
    (s.into_owned(), label(enc, false))
}

fn label(enc: &'static Encoding, bom: bool) -> &'static str {
    if enc == UTF_8 {
        if bom { "UTF-8 (BOM)" } else { "UTF-8" }
    } else if enc == UTF_16LE {
        "UTF-16LE"
    } else if enc == UTF_16BE {
        "UTF-16BE"
    } else {
        enc.name()
    }
}

/// 合法 UTF-8；允許結尾被截斷的不完整字元（預覽只讀前段）。
pub fn is_utf8_prefix(b: &[u8]) -> bool {
    match std::str::from_utf8(b) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none() && b.len() - e.valid_up_to() < 4,
    }
}

/// 沒有 BOM 的 UTF-16：大量 0 位元組集中在奇數或偶數位置。
fn utf16_guess(b: &[u8]) -> Option<&'static Encoding> {
    let n = b.len().min(4096) & !1;
    if n < 4 {
        return None;
    }
    let (mut even0, mut odd0) = (0usize, 0usize);
    for i in (0..n).step_by(2) {
        if b[i] == 0 {
            even0 += 1;
        }
        if b[i + 1] == 0 {
            odd0 += 1;
        }
    }
    let half = n / 2;
    if odd0 * 10 >= half * 4 && even0 * 20 < half {
        Some(UTF_16LE)
    } else if even0 * 10 >= half * 4 && odd0 * 20 < half {
        Some(UTF_16BE)
    } else {
        None
    }
}

/// 看起來是二進位檔（含 NUL 且不是 UTF-16 文字）。
pub fn looks_binary(b: &[u8]) -> bool {
    let head = &b[..b.len().min(8192)];
    if Encoding::for_bom(head).is_some() {
        return false;
    }
    head.contains(&0) && utf16_guess(head).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_encodings() {
        let text = "繁體中文測試：今天天氣很好，我們去公園散步。程式碼預覽應該正確顯示這些字。";
        // UTF-8
        assert_eq!(decode(text.as_bytes()), (text.to_string(), "UTF-8"));
        // UTF-8 BOM
        let mut b = vec![0xEF, 0xBB, 0xBF];
        b.extend_from_slice(text.as_bytes());
        assert_eq!(decode(&b), (text.to_string(), "UTF-8 (BOM)"));
        // Big5
        let (big5, _, _) = encoding_rs::BIG5.encode(text);
        let (s, enc) = decode(&big5);
        assert_eq!(enc, "Big5");
        assert_eq!(s, text);
        // UTF-16LE with / without BOM
        let u16le: Vec<u8> = text.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let mut withbom = vec![0xFF, 0xFE];
        withbom.extend_from_slice(&u16le);
        assert_eq!(decode(&withbom), (text.to_string(), "UTF-16LE"));
        let ascii16: Vec<u8> = "hello world, plain ascii in utf16".encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        assert_eq!(decode(&ascii16).1, "UTF-16LE");
        // UTF-16BE BOM
        let mut be = vec![0xFE, 0xFF];
        be.extend(text.encode_utf16().flat_map(|c| c.to_be_bytes()));
        assert_eq!(decode(&be), (text.to_string(), "UTF-16BE"));
        // 截斷的 UTF-8 仍視為 UTF-8
        let bytes = text.as_bytes();
        assert!(is_utf8_prefix(&bytes[..bytes.len() - 1]));
        // 二進位
        assert!(looks_binary(&[0x4d, 0x5a, 0x90, 0, 3, 0, 0, 0, 4, 0, 0, 0, 0xff, 0xff, 0x12, 0x34]));
        assert!(!looks_binary(text.as_bytes()));
        assert!(!looks_binary(&withbom));
        for short in ["台電報告", "設定檔 = 預設值", "// 註解：讀取資料"] {
            let (b, _, _) = encoding_rs::BIG5.encode(short);
            assert_eq!(decode(&b).0, short, "短 Big5：{}", short);
        }
        // GBK 簡體也能猜（不強求名稱，只要解得回來）
        let sc = "简体中文测试，这是一段比较长的文字用来让侦测器判断编码。";
        let (gbk, _, _) = encoding_rs::GBK.encode(sc);
        assert_eq!(decode(&gbk).0, sc);
    }
}
