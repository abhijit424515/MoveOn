use crate::util;

pub const KINDS: [&str; 5] = ["fix", "review", "task", "idea", "ask"];
pub const GOAL_MAX: usize = 40;
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub fn parse_kind(s: &str) -> Result<String, String> {
    let k = s.trim().to_ascii_lowercase();
    if KINDS.contains(&k.as_str()) {
        Ok(k)
    } else {
        Err(format!("kind must be one of {}", KINDS.join(", ")))
    }
}

pub fn parse_goal(s: &str) -> Result<String, String> {
    let g = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let n = g.chars().count();
    if g.is_empty() {
        return Err("the goal is empty".into());
    }
    if n > GOAL_MAX {
        return Err(format!(
            "the goal is {n} characters; keep it to {GOAL_MAX}, it has to fit in a terminal tab"
        ));
    }
    if g.chars().any(char::is_control) {
        return Err("the goal contains control characters".into());
    }
    Ok(g)
}

pub fn short_date(epoch: f64) -> String {
    let secs = epoch as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    format!(
        "{}{}",
        tm.tm_mday,
        MONTHS[tm.tm_mon.rem_euclid(12) as usize]
    )
}

pub fn title(
    kind: &str,
    reference: Option<&str>,
    goal: &str,
    done: usize,
    total: usize,
    date: &str,
) -> String {
    let mut out = format!("{kind}::");
    if let Some(r) = reference {
        out.push_str(r);
        out.push(' ');
    }
    out.push_str(goal);
    if total > 0 {
        out.push_str(&format!(" [{done}/{total}]"));
    }
    out.push(' ');
    out.push_str(date);
    out
}

fn pull_request(text: &str) -> Option<String> {
    let rest = &text[text.find("github.com/")? + "github.com/".len()..];
    let mut parts = rest.split('/');
    let (_owner, repo, kind, tail) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let number: String = tail.chars().take_while(char::is_ascii_digit).collect();
    let safe = repo
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    (kind == "pull" && safe && !number.is_empty()).then(|| format!("{repo}#{number}"))
}

fn ticket(text: &str) -> Option<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .find(|w| {
            w.split_once('-').is_some_and(|(p, n)| {
                p.len() >= 3
                    && p.chars().all(|c| c.is_ascii_uppercase())
                    && n.len() >= 2
                    && n.chars().all(|c| c.is_ascii_digit())
            })
        })
        .map(String::from)
}

pub fn find_reference(text: &str) -> Option<String> {
    pull_request(text)
        .or_else(|| ticket(text))
        .map(|r| util::truncate_chars(&r, 40))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_puts_reference_first_and_date_last() {
        assert_eq!(
            title("fix", Some("NEX-23042"), "release versions", 2, 4, "24Dec"),
            "fix::NEX-23042 release versions [2/4] 24Dec"
        );
        assert_eq!(
            title("ask", None, "is OpenBot worth it", 0, 0, "24Dec"),
            "ask::is OpenBot worth it 24Dec"
        );
    }

    #[test]
    fn finds_tickets_and_pull_requests() {
        let pr = "look at https://github.com/nexla/backend-connectors/pull/3081/files for NEX-1234";
        assert_eq!(
            find_reference(pr).as_deref(),
            Some("backend-connectors#3081")
        );
        assert_eq!(
            find_reference("close (NEX-23208), please").as_deref(),
            Some("NEX-23208")
        );
        for none in [
            "https://github.com/nexla/repo/issues/12",
            "encode as UTF-8",
            "the wave-2 tables",
            "",
        ] {
            assert_eq!(find_reference(none), None, "{none}");
        }
    }

    #[test]
    fn goal_is_collapsed_and_limited() {
        assert_eq!(parse_goal("  a \n b ").unwrap(), "a b");
        assert!(parse_goal(" ").is_err());
        assert!(parse_goal(&"x".repeat(GOAL_MAX + 1)).is_err());
        assert!(parse_goal("a\u{1b}]2;b").is_err());
    }

    #[test]
    fn kinds_are_checked() {
        assert_eq!(parse_kind("Fix").unwrap(), "fix");
        assert!(parse_kind("chore").is_err());
    }
}
