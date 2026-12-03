use vosu_adapter_support::json::{push_str, write_str_content};

pub(super) fn joined_path(folder: &str, background: &str) -> String {
    join_node_path(folder, background, std::path::MAIN_SEPARATOR)
}

#[inline]
fn is_simple_segment(segment: &str, separator: char) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment
            .bytes()
            .any(|b| b == b'/' || b == b'\\' || (separator == '\\' && b == b':'))
}

/// Writes `joined_path(folder, background)` as a JSON string directly into `out`
/// without allocating on simple relative segments.
#[inline]
pub(super) fn push_joined_path(out: &mut Vec<u8>, folder: &str, background: &str) {
    let separator = std::path::MAIN_SEPARATOR;
    if folder.is_empty() && background.is_empty() {
        out.extend_from_slice(b"\".\"");
        return;
    }
    if folder.is_empty() && is_simple_segment(background, separator) {
        push_str(out, background);
        return;
    }
    if background.is_empty() && is_simple_segment(folder, separator) {
        push_str(out, folder);
        return;
    }
    if is_simple_segment(folder, separator) && is_simple_segment(background, separator) {
        out.push(b'"');
        write_str_content(out, folder);
        if separator == '\\' {
            out.extend_from_slice(b"\\\\");
        } else {
            out.push(separator as u8);
        }
        write_str_content(out, background);
        out.push(b'"');
        return;
    }
    let fallback = join_node_path(folder, background, separator);
    push_str(out, &fallback);
}

pub(super) fn join_node_path(folder: &str, background: &str, separator: char) -> String {
    let mut joined = String::new();
    let mut root_length = 0;
    let mut saw_path = false;

    for path in [folder, background] {
        if path.is_empty() {
            continue;
        }
        let path = if separator == '\\' {
            path.replace('/', "\\")
        } else {
            path.to_owned()
        };

        if !saw_path {
            let leading = path
                .chars()
                .take_while(|character| *character == separator)
                .count();
            root_length = if separator == '\\' && leading >= 2 {
                2
            } else {
                usize::from(leading != 0)
            };
            saw_path = true;
        }
        if !joined.is_empty() && !joined.ends_with(separator) {
            joined.push(separator);
        }
        joined.push_str(path.trim_start_matches(separator));
    }

    for _ in 0..root_length {
        joined.insert(0, separator);
    }
    normalize_node_path(&joined, separator)
}

fn normalize_node_path(path: &str, separator: char) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }

    let leading = path
        .chars()
        .take_while(|character| *character == separator)
        .count();
    let root_length = if separator == '\\' && leading >= 2 {
        2
    } else {
        usize::from(leading != 0)
    };
    let bytes = path.as_bytes();
    let rooted_drive = separator == '\\'
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
        && bytes.get(2) == Some(&(separator as u8));
    let absolute = root_length != 0 || rooted_drive;
    let trailing = path.ends_with(separator);
    let protected_components = if separator == '\\' && root_length == 2 {
        2
    } else {
        usize::from(rooted_drive)
    };
    let mut components = Vec::new();
    for component in path.split(separator) {
        match component {
            "" | "." => {}
            ".." if components.len() > protected_components
                && components.last().is_some_and(|last| *last != "..") =>
            {
                components.pop();
            }
            ".." if !absolute => components.push(component),
            ".." => {}
            value => components.push(value),
        }
    }
    let is_unc_root = separator == '\\' && root_length == 2 && components.len() == 2;

    let mut result = components.join(&separator.to_string());
    for _ in 0..root_length {
        result.insert(0, separator);
    }
    if result.is_empty() {
        result.push(if absolute { separator } else { '.' });
    }
    let root = separator.to_string().repeat(root_length);
    if (trailing || is_unc_root) && result != root {
        result.push(separator);
    }
    result
}
