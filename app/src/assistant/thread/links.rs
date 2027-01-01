use percent_encoding::percent_decode_str;
use philoop::note::{NOTE_FOLDER, RUN_FOLDER};

fn file_url(s: &str) -> bool {
    s.get(..5)
        .is_some_and(|head| head.eq_ignore_ascii_case("file:"))
}

/// Old conversations can come from another machine. Recognize both path
/// conventions without probing the filesystem or opening agent-provided URLs.
fn temporary_file(target: &str) -> Option<String> {
    let target = target.trim().trim_matches(['<', '>', '`']);
    let path = if file_url(target) {
        &target[5..]
    } else if target.contains("://") {
        return None;
    } else {
        target
    };
    let decoded = percent_decode_str(path)
        .decode_utf8_lossy()
        .replace('\\', "/");
    let path = decoded.trim_start_matches('/').trim_start_matches("?/");
    let path = path.strip_prefix("localhost/").unwrap_or(path);
    let path = path.split(['?', '#']).next()?.trim_end_matches('/');
    let (dir, name) = path.rsplit_once('/')?;
    let dir = format!("{}/", dir.to_ascii_lowercase());
    let private = dir.split('/').any(|part| {
        part.starts_with(RUN_FOLDER) || part.starts_with(NOTE_FOLDER) || part == "philoop-working"
    });
    let working = dir.split_once("/unsaved/").is_some_and(|(parent, child)| {
        parent
            .rsplit('/')
            .next()
            .is_some_and(|part| part.starts_with("philoop"))
            || child
                .split('/')
                .next()
                .is_some_and(|id| uuid::Uuid::try_parse(id).is_ok())
    });
    let temp = std::env::temp_dir()
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let root = temp.trim_matches('/');
    let absolute =
        file_url(target) || decoded.starts_with('/') || dir.as_bytes().get(1) == Some(&b':');
    let scratch = absolute
        && ((!root.is_empty() && dir.starts_with(&format!("{root}/")))
            || ["tmp/", "private/tmp/", "var/tmp/", "private/var/tmp/"]
                .iter()
                .any(|prefix| dir.starts_with(prefix))
            || dir.contains("/appdata/local/temp/")
            || dir.contains("/appdata/local/tempstate/")
            || dir.get(1..).is_some_and(|rest| {
                rest.starts_with(":/temp/")
                    || rest.starts_with(":/tmp/")
                    || rest.starts_with(":/windows/temp/")
            })
            || (dir
                .trim_start_matches("private/")
                .starts_with("var/folders/")
                && dir.contains("/t/")));
    (private || working || scratch).then(|| {
        name.chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .replace('[', "\\[")
            .replace(']', "\\]")
    })
}

fn end_of_target(text: &str, bare: bool) -> usize {
    let mut depth = 0;
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            ')' | '\n' | '\r' => return i,
            '>' | '<' | '`' | '"' | '\'' | ']' | '|' if bare => return i,
            _ if bare && c.is_whitespace() => return i,
            _ => {}
        }
    }
    text.len()
}

fn markdown(text: &str) -> Option<(&str, &str, usize)> {
    let after = text.strip_prefix('[')?;
    let end = after.find(['[', ']', '\n'])?;
    let target = after[end..].strip_prefix("](")?;
    let close = end_of_target(target, false);
    let rest = target[close..].strip_prefix(')')?;
    Some((&after[..end], &target[..close], text.len() - rest.len()))
}

/// Normalize once when a reply arrives or is restored, so the transcript,
/// saved chat and next agent turn all use the same readable references.
pub(super) fn readable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some((label, target, n)) = markdown(rest) {
            if let Some(name) = temporary_file(target) {
                if label.trim().is_empty() || temporary_file(label).is_some() {
                    out.push_str(&name);
                } else {
                    out.push_str(label);
                }
            } else {
                out.push_str(&rest[..n]);
            }
            rest = &rest[n..];
            continue;
        }
        if let Some(url) = rest.strip_prefix('<').filter(|s| file_url(s)) {
            if let Some((target, after)) = url.split_once('>') {
                if let Some(name) = temporary_file(target) {
                    out.push_str(&name);
                    rest = after;
                    continue;
                }
            }
        }
        if file_url(rest)
            && !out.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '/' | '_' | '-'))
        {
            let target =
                rest[..end_of_target(rest, true)].trim_end_matches(['.', ',', ';', ':', '!', '?']);
            if let Some(name) = temporary_file(target) {
                out.push_str(&name);
                rest = &rest[target.len()..];
                continue;
            }
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_and_working_copy_references_keep_readable_labels_or_filenames() {
        for target in [
            "file:///C:/Users/P/AppData/Local/Temp/philoop-listen-abc/home/patch.pact",
            "file:///C%3A/Users/P/AppData/Local/Philoop-scad/Unsaved/492a92f628df43f4979649845c48c7b9/patch.pact",
            r"\\?\C:\scratch\philoop-listen-156\Antigravity\patch.pact",
            "file:///private/var/folders/p5/bt/T/session/patch.pact",
            "file://localhost/tmp/session/patch.pact",
            "/custom/scratch/philoop-note-19/patch.pact",
            "file:///custom/Philoop-Working/5cece4d0/patch.pact",
        ] {
            let text = format!("| Keys | [**Warm keys**]({target}) |");
            assert_eq!(readable(&text), "| Keys | **Warm keys** |", "{target}");
        }
        let url = "file:///tmp/Philoop%20(2)/%C3%89cho%20(1).pact";
        let text = format!("From <{url}>, [{url}]({url}) and {url}.");
        assert_eq!(
            readable(&text),
            "From Écho (1).pact, Écho (1).pact and Écho (1).pact."
        );
        assert_eq!(readable("`FILE:///C:/TEMP/drums.pact`"), "`drums.pact`");
    }

    #[test]
    fn saved_files_documents_and_web_links_stay_intact() {
        for text in [
            "[Keys](file:///C:/Users/P/Music/Temp/keys.pact)",
            "[Project](file:///Users/Me/Project/Unsaved/idea.phlp)",
            "file:///home/jules/music/keys.pact",
            "[Clip](Samples/tmp/hit.wav)",
            "[Manual](https://docs.example.org/tmp/philoop-listen-ref/keys.pact)",
            "https://example.org/file:///tmp/docs",
            "My profile: electric piano. Check the file: keyboard.pact.",
        ] {
            assert_eq!(readable(text), text);
        }
    }
}
