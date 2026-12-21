//! Folders the AI may save downloads into: Windows paths checked as text, so the rules are
//! the same on every build and nothing on disk is touched.

/// Longer paths run into Windows' 260-character limit once qBittorrent adds the torrent's files.
/// Windows counts UTF-16 units, so an emoji counts twice.
const MAX_LEN: usize = 240;

/// Folders that hold programs, settings or things Windows runs: never a place for a download,
/// even when an allowed folder holds them (`C:\Users\Matt` holds AppData and Startup).
const NEVER: [&str; 6] = ["appdata", "start menu", "startup", "programdata", "program files", "program files (x86)"];

/// Whether a path goes through a system or app folder: one of `NEVER` anywhere, or Windows at
/// the top of a drive.
fn protected(parts: &[String]) -> bool {
    parts.iter().skip(1).any(|p| NEVER.contains(&p.to_lowercase().as_str()))
        || parts.get(1).is_some_and(|p| p.eq_ignore_ascii_case("windows"))
}

/// Device names Windows reserves in any folder, with or without an extension.
fn reserved(part: &str) -> bool {
    let base = part.split('.').next().unwrap_or("").trim().to_uppercase();
    if ["CON", "PRN", "AUX", "NUL"].contains(&base.as_str()) {
        return true;
    }
    let mut chars = base.chars();
    let head: String = chars.by_ref().take(3).collect();
    let rest: Vec<char> = chars.collect();
    (head == "COM" || head == "LPT") && rest.len() == 1 && (rest[0].is_ascii_digit() || "¹²³".contains(rest[0]))
}

/// A full drive path as its parts, the drive first and upper-cased: `e:/Movies/` is
/// `["E:", "Movies"]`. Anything else, or anything Windows would read differently from how it
/// is written, is refused with the reason.
pub fn parse(path: &str) -> Result<Vec<String>, String> {
    let bad = |why: &str| Err(format!("\"{}\" {}", path, why));
    if path.encode_utf16().count() > MAX_LEN {
        return bad(&format!("is longer than {} characters", MAX_LEN));
    }
    let path = path.replace('/', "\\");
    let b = path.as_bytes();
    if !(b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\') {
        return bad("is not a full folder path such as E:\\Movies");
    }
    let mut parts = vec![format!("{}:", (b[0] as char).to_ascii_uppercase())];
    for part in path[3..].split('\\').filter(|p| !p.is_empty()) {
        if part == "." || part == ".." {
            return bad("can't use . or .. in it");
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return bad("has a folder name that ends with a dot or a space");
        }
        if part.chars().any(|c| c.is_control() || "<>:\"|?*".contains(c)) {
            return bad("has a character Windows doesn't allow in folder names");
        }
        if reserved(part) {
            return bad(&format!("uses {}, a name Windows keeps for devices", part));
        }
        parts.push(part.to_string());
    }
    Ok(parts)
}

/// Parts back as a path: `E:\Movies\2026`, or `E:\` for a drive alone.
pub fn show(parts: &[String]) -> String {
    match parts {
        [drive] => format!("{}\\", drive),
        _ => parts.join("\\"),
    }
}

/// Whether `path` is `root` or a folder inside it, ignoring case as Windows does.
pub fn inside(path: &[String], root: &[String]) -> bool {
    path.len() >= root.len() && path.iter().zip(root).all(|(a, b)| a.to_lowercase() == b.to_lowercase())
}

/// `folder` as a path when it is one of `roots` or inside one. Roots that aren't full paths
/// allow nothing. The closest allowed folder keeps its own spelling: a case-sensitive folder
/// can hold both `Movies` and `movies`, and lower-casing can make different names match.
pub fn check(folder: &str, roots: &[String]) -> Result<String, String> {
    let path = parse(folder)?;
    let roots: Vec<Vec<String>> = roots.iter().filter_map(|r| parse(r).ok()).collect();
    if let Some(root) = roots.iter().filter(|r| inside(&path, r)).max_by_key(|r| r.len()) {
        let exact: Vec<String> = root.iter().chain(&path[root.len()..]).cloned().collect();
        if protected(&exact) {
            return Err(format!("{} is in a Windows system or app folder, where Port Sync never lets the AI save.", show(&exact)));
        }
        return Ok(show(&exact));
    }
    let allowed: Vec<String> = roots.iter().map(|r| show(r)).collect();
    let allowed = if allowed.is_empty() { "none".to_string() } else { allowed.join(", ") };
    Err(format!(
        "{} is not in a folder Port Sync allows. Allowed: {}. Add folders to downloadFolders in config.json.",
        show(&path),
        allowed
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(list: &[&str]) -> Vec<String> {
        list.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn full_drive_paths_parse() {
        assert_eq!(parse(r"E:\Movies"), Ok(parts(&["E:", "Movies"])));
        assert_eq!(parse("e:/movies/2026/"), Ok(parts(&["E:", "movies", "2026"])));
        assert_eq!(parse(r"E:\"), Ok(parts(&["E:"])));
        assert_eq!(parse(r"E:\\Movies\\"), Ok(parts(&["E:", "Movies"])));
        assert!(parse(&format!(r"E:\{}", "\u{1F600}".repeat(118))).is_ok(), "239 UTF-16 units");
    }

    #[test]
    fn anything_else_is_refused() {
        let long = format!(r"E:\{}", "a".repeat(240));
        // Windows counts UTF-16 units: each of these takes two.
        let wide = format!(r"E:\{}", "\u{1F600}".repeat(119));
        let bad = [
            "",
            "Movies",
            r"\Movies",
            r"\\server\share",
            r"\\?\E:\Movies",
            r"\\.\E:",
            "E:Movies",
            r"E:\Movies\..\Windows",
            r"E:\Movies\.",
            r"E:\Movies\x.",
            "E:\\Movies\\x ",
            r"E:\Mo:vies",
            r"E:\a<b",
            r"E:\a|b",
            r"E:\a*b",
            r"E:\a?b",
            "E:\\a\u{1}b",
            r"E:\CON",
            r"E:\nul.txt",
            r"E:\com1",
            r"E:\LPT9.log",
            "E:\\COM\u{b9}",
            &long,
            &wide,
        ];
        for p in bad {
            assert!(parse(p).is_err(), "{:?} should be refused", p);
        }
    }

    #[test]
    fn folders_match_whatever_the_case_and_slashes() {
        assert_eq!(check("e:/movies/2026/", &[r"E:\Movies".into()]), Ok(r"E:\Movies\2026".into()));
        assert_eq!(check(r"E:\Movies", &[r"E:\Movies".into()]), Ok(r"E:\Movies".into()));
    }

    #[test]
    fn the_allowed_folder_keeps_its_own_spelling() {
        // A case-sensitive folder can hold both E:\Movies and E:\movies: the allowed one is used.
        assert_eq!(check(r"E:\MOVIES\x", &[r"E:\Movies".into()]), Ok(r"E:\Movies\x".into()));
        // Lower-casing turns these two different names into the same text.
        assert_eq!(check("E:\\i\u{307}\\x", &["E:\\\u{130}".into()]), Ok("E:\\\u{130}\\x".into()));
        // NTFS keeps a Kelvin-sign "Kids" apart from "Kids"; lower-casing doesn't.
        assert_eq!(check("E:\\\u{212A}ids\\x", &[r"E:\Kids".into()]), Ok(r"E:\Kids\x".into()));
        // The closest allowed folder decides the spelling.
        let roots = [r"D:\Downloads".to_string(), r"D:\Downloads\TV Shows".to_string()];
        assert_eq!(check(r"d:\downloads\tv shows\S1", &roots), Ok(r"D:\Downloads\TV Shows\S1".into()));
    }

    #[test]
    fn system_and_app_folders_are_refused_even_inside_an_allowed_one() {
        let home = [r"C:\Users\Matt".to_string(), r"C:\".to_string()];
        for p in [
            r"C:\Users\Matt\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup",
            r"C:\Users\Matt\appdata\Local\x",
            r"C:\Windows\Temp",
            r"C:\Program Files\x",
            r"C:\Program Files (x86)\x",
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\StartUp",
        ] {
            let e = check(p, &home).unwrap_err();
            assert!(e.contains("never"), "{}: {}", p, e);
        }
        assert_eq!(check(r"C:\Users\Matt\Videos\Windows Tips", &home), Ok(r"C:\Users\Matt\Videos\Windows Tips".into()));
        assert!(check(r"E:\Software\Windows", &[r"E:\".into()]).is_ok(), "only a Windows folder at the top of a drive");
    }

    #[test]
    fn a_folder_beside_an_allowed_one_is_refused() {
        let e = check(r"E:\Movies2", &[r"E:\Movies".into()]).unwrap_err();
        assert!(e.contains(r"E:\Movies") && e.contains("downloadFolders"), "{}", e);
        let startup = r"C:\Users\Matt\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup";
        assert!(check(startup, &[r"C:\Users\Matt\Downloads".into()]).is_err());
    }

    #[test]
    fn bad_roots_allow_nothing() {
        assert!(check(r"E:\Movies", &["Movies".into(), r"\\server\x".into()]).is_err());
    }
}
