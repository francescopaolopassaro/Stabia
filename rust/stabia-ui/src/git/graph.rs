//! The history drawn as lanes, one line for each commit.

use super::repo::Commit;

/// A character of the drawing and the colour of its lane.
pub(crate) type Cell = (char, usize);

/// For each commit, the lanes as they cross its line: `●` the commit (`◎` a merge), `│` a branch
/// going past, `╯` one that ends here and `╮` one that starts.
pub(crate) fn lanes(commits: &[Commit]) -> Vec<Vec<Cell>> {
    // The commit each lane is waiting for, and its colour.
    let mut open: Vec<Option<(String, usize)>> = Vec::new();
    let mut colours = 0;
    let mut rows = Vec::with_capacity(commits.len());
    let free = |open: &mut Vec<Option<(String, usize)>>| {
        open.iter().position(Option::is_none).unwrap_or_else(|| {
            open.push(None);
            open.len() - 1
        })
    };
    for commit in commits {
        let mine: Vec<usize> = open.iter().enumerate().filter(|(_, l)| l.as_ref().is_some_and(|l| l.0 == commit.sha)).map(|(i, _)| i).collect();
        let lane = mine.first().copied().unwrap_or_else(|| free(&mut open));
        let colour = match &open[lane] {
            Some((_, colour)) => *colour,
            None => {
                colours += 1;
                colours - 1
            }
        };
        // What happens to the other lanes on this line.
        let mut row: Vec<Option<Cell>> = open.iter().map(|l| l.as_ref().map(|l| ('│', l.1))).collect();
        row.resize(open.len().max(lane + 1), None);
        let mut links: Vec<(usize, char, usize)> = Vec::new();
        for &other in mine.iter().skip(1) {
            links.push((other, '╯', open[other].as_ref().map_or(colour, |l| l.1)));
            open[other] = None;
        }
        open[lane] = None;
        for (nth, parent) in commit.parents.iter().enumerate() {
            // The first parent keeps this lane even when another already waits for it: they join
            // at the parent's own line.
            if nth == 0 {
                open[lane] = Some((parent.clone(), colour));
                continue;
            }
            match open.iter().position(|l| l.as_ref().is_some_and(|l| &l.0 == parent)) {
                // Already awaited: the line goes over to it.
                Some(at) if at != lane => links.push((at, '┤', open[at].as_ref().map_or(colour, |l| l.1))),
                Some(_) => {}
                None => {
                    let new = free(&mut open);
                    open[new] = Some((parent.clone(), colours));
                    links.push((new, '╮', colours));
                    colours += 1;
                }
            }
        }
        row.resize(row.len().max(open.len()), None);
        row[lane] = Some((if commit.parents.len() > 1 { '◎' } else { '●' }, colour));
        for &(at, shape, link) in &links {
            row.resize(row.len().max(at + 1), None);
            row[at] = Some((if at < lane { mirrored(shape) } else { shape }, link));
        }
        let ends: Vec<usize> = links.iter().map(|l| l.0).collect();
        let (from, to) = ends.iter().fold((lane, lane), |(from, to), &e| (from.min(e), to.max(e)));
        let mut cells = Vec::with_capacity(row.len() * 2);
        for (i, cell) in row.iter().enumerate() {
            let crossed = i >= from && i < to;
            cells.push(match cell {
                Some(cell) => *cell,
                None if crossed && i > from => ('─', colour),
                None => (' ', colour),
            });
            cells.push((if crossed { '─' } else { ' ' }, colour));
        }
        while cells.last().is_some_and(|c| c.0 == ' ') {
            cells.pop();
        }
        rows.push(cells);
        while open.last().is_some_and(Option::is_none) {
            open.pop();
        }
    }
    rows
}

fn mirrored(shape: char) -> char {
    match shape {
        '╯' => '╰',
        '╮' => '╭',
        '┤' => '├',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_that_is_merged_takes_a_lane_of_its_own() {
        let commit = |sha: &str, parents: &[&str]| Commit {
            sha: sha.into(),
            parents: parents.iter().map(|p| p.to_string()).collect(),
            author: String::new(),
            when: String::new(),
            refs: String::new(),
            subject: String::new(),
        };
        let history = [commit("m", &["a", "b"]), commit("b", &["r"]), commit("a", &["r"]), commit("r", &[])];
        let drawn: Vec<String> = lanes(&history).iter().map(|row| row.iter().map(|c| c.0).collect()).collect();
        assert_eq!(drawn, ["◎─╮", "│ ●", "● │", "●─╯"]);
    }
}
