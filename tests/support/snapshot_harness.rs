pub fn assert_snapshot(name: &str, actual: &str, expected: &str) {
    let actual = normalize_snapshot(actual);
    let expected = normalize_snapshot(expected);
    assert_eq!(actual, expected, "snapshot `{name}` mismatch");
}

pub fn normalize_snapshot(text: &str) -> String {
    let mut normalized = String::new();
    for line in text.lines() {
        let mut line = line.trim_end().to_string();
        while let Some(start) = line.find(" [") {
            let rest = &line[start + 2..];
            let Some(end_rel) = rest.find(']') else {
                break;
            };
            if rest[..end_rel]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'.')
            {
                line.replace_range(start..start + 2 + end_rel + 1, "");
            } else {
                break;
            }
        }
        normalized.push_str(&line);
        normalized.push('\n');
    }
    normalized
}
