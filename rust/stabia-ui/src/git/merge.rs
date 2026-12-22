//! A file with conflict markers, resolved one block at a time.

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Pick {
    Ours,
    Theirs,
    Both,
}

#[derive(Debug)]
pub(crate) enum Part {
    Same(Vec<String>),
    Conflict { ours: Vec<String>, theirs: Vec<String>, pick: Option<Pick> },
}

/// The file in parts; `None` when it has no complete conflict. Lines keep their endings.
pub(crate) fn parse(text: &str) -> Option<Vec<Part>> {
    let mut parts = Vec::new();
    let mut same = Vec::new();
    let mut lines = text.split_inclusive('\n');
    let mut found = false;
    while let Some(line) = lines.next() {
        if !line.starts_with("<<<<<<<") {
            same.push(line.to_string());
            continue;
        }
        let (mut ours, mut theirs, mut side) = (Vec::new(), Vec::new(), 0);
        loop {
            let line = lines.next()?;
            if line.starts_with(">>>>>>>") {
                break;
            } else if line.starts_with("|||||||") {
                // The common ancestor, in the diff3 style: shown by neither side.
                side = 1;
            } else if line.trim_end() == "=======" {
                side = 2;
            } else if side == 0 {
                ours.push(line.to_string());
            } else if side == 2 {
                theirs.push(line.to_string());
            }
        }
        parts.push(Part::Same(std::mem::take(&mut same)));
        parts.push(Part::Conflict { ours, theirs, pick: None });
        found = true;
    }
    parts.push(Part::Same(same));
    found.then_some(parts)
}

/// The resolved file, once every conflict has its choice.
pub(crate) fn joined(parts: &[Part]) -> Option<String> {
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Same(lines) => out.extend(lines.iter().map(String::as_str)),
            Part::Conflict { ours, theirs, pick } => {
                let pick = (*pick)?;
                if pick != Pick::Theirs {
                    out.extend(ours.iter().map(String::as_str));
                }
                if pick != Pick::Ours {
                    out.extend(theirs.iter().map(String::as_str));
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_conflict_takes_its_own_side() {
        let text = "a\r\n<<<<<<< HEAD\r\nmine\r\n||||||| base\r\nold\r\n=======\r\ntheirs\r\n>>>>>>> other\r\nz";
        let mut parts = parse(text).unwrap();
        assert_eq!(joined(&parts), None);
        for part in &mut parts {
            if let Part::Conflict { pick, .. } = part {
                *pick = Some(Pick::Both);
            }
        }
        assert_eq!(joined(&parts).unwrap(), "a\r\nmine\r\ntheirs\r\nz");
        assert!(parse("<<<<<<< never closed\n").is_none());
    }
}
