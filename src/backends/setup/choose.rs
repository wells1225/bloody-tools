use crate::Result;
use std::{
    collections::BTreeSet,
    io::{self, Write},
};

fn selection(input: &str, count: usize) -> Option<BTreeSet<usize>> {
    let mut result = BTreeSet::new();
    for part in input.split(',') {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let first = first.trim().parse::<usize>().ok()?;
        let last = last.trim().parse::<usize>().ok()?;
        if first == 0 || first > last || last > count {
            return None;
        }
        result.extend(first - 1..last);
    }
    Some(result)
}

fn prompt(w: &mut impl Write, message: &str) -> Result<String> {
    write!(w, "{message} ")?;
    w.flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(answer.trim().to_owned())
}

pub fn numbers(w: &mut impl Write, question: &str, count: usize) -> Result<BTreeSet<usize>> {
    let all = if count == 1 {
        "1".to_owned()
    } else {
        format!("1-{count}")
    };
    let message = format!("{question} Enter numbers ({all} for all), or press Enter to skip:");
    loop {
        let input = prompt(w, &message)?;
        if input.is_empty() {
            return Ok(BTreeSet::new());
        }
        if let Some(indices) = selection(&input, count) {
            return Ok(indices);
        }
        writeln!(w, "Use numbers from 1 to {count}.")?;
    }
}

pub(super) fn agreed(answer: &str) -> bool {
    let answer = answer.trim();
    answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")
}

pub fn confirm(w: &mut impl Write, question: &str) -> Result<bool> {
    let answer = prompt(w, &format!("{question} [y/N]"))?;
    Ok(agreed(&answer))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranges_require_explicit_valid_numbers() {
        assert_eq!(selection("1, 3-5,3", 5), Some(BTreeSet::from([0, 2, 3, 4])));
        for value in [
            "all",
            "*",
            "0",
            "1-0",
            "1-6",
            "4-3",
            "1,",
            "1-999999999999999",
        ] {
            assert!(selection(value, 5).is_none());
        }
    }

    #[test]
    fn only_a_clear_yes_agrees() {
        for word in ["y", "Y", "yes", "YES"] {
            assert!(agreed(word), "{word:?}");
            for (before, after) in [(" ", ""), ("", " "), ("  ", "\r\n"), ("\t", "\n")] {
                let wrapped = format!("{before}{word}{after}");
                assert!(agreed(&wrapped), "{wrapped:?}");
            }
        }
        for value in ["", "n", "no", "yep", "yes please", "1", "ye", " yess "] {
            assert!(!agreed(value), "{value:?}");
        }
    }
}
