//! A question asked while a meeting records (`meeting.ask`), answered by the summary model from
//! the live lines so far. When they do not all fit the model, the newest lines that fit are
//! sent, and the answer says from when.

use super::live::LiveCallTurn;
use super::stage::format_timestamp;
use super::summary::{self, MeetingPrompt};
use crate::style::prompts::meeting;
use crate::unicode_text::trim_whitespaces_and_newlines;

/// The most tokens an answer may take: a few sentences or a short list.
pub const ANSWER_TOKENS: u32 = 400;

/// The request for one question, and the time of the first line it reads when the earlier
/// ones were left out to fit.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveQuestion {
    pub prompt: MeetingPrompt,
    pub read_from: Option<f64>,
}

/// The request asking `question` about `turns`, `now` seconds into the call, from the newest
/// lines that `fits`; or what to tell the person when there is nothing to ask about.
pub fn question(
    question: &str,
    turns: &[LiveCallTurn],
    now: f64,
    fits: &dyn Fn(&MeetingPrompt) -> bool,
) -> Result<LiveQuestion, String> {
    let question = trim_whitespaces_and_newlines(question);
    if question.is_empty() {
        return Err("Type a question.".into());
    }
    if turns.is_empty() {
        return Err("Nothing has been said yet.".into());
    }
    let task = meeting::ask(question, &format_timestamp(now));
    let asked = |from: usize| summary::prompt(&task, &lines(&turns[from..]), &[], ANSWER_TOKENS);
    // The fewest lines left out: whether the rest fits only gets truer as more are left out.
    let (mut low, mut high) = (0, turns.len() - 1);
    if !fits(&asked(high)) {
        return Err("Even the last line said is too long for the model.".into());
    }
    while low < high {
        let middle = (low + high) / 2;
        if fits(&asked(middle)) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    Ok(LiveQuestion {
        prompt: asked(low),
        read_from: (low > 0).then(|| turns[low].at),
    })
}

/// The answer to show: the reply, checked, with where it read from when it did not read it all.
pub fn answer(reply: &str, asked: &LiveQuestion) -> Result<String, String> {
    let reply = summary::checked_reply(reply, &asked.prompt.user).map_err(|e| e.to_string())?;
    if reply.is_empty() {
        return Err("The model gave no answer.".into());
    }
    Ok(match asked.read_from {
        Some(at) => format!(
            "{reply}\n\n(Read from {} on: the call so far is too long for the model.)",
            format_timestamp(at)
        ),
        None => reply,
    })
}

/// One line per turn: `[12:40] Them: …`, a far-side line named when the call window showed who.
fn lines(turns: &[LiveCallTurn]) -> String {
    turns
        .iter()
        .map(|turn| {
            let who = turn.name.as_deref().unwrap_or(turn.side.label());
            format!("[{}] {who}: {}", format_timestamp(turn.at), turn.text)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::meetings::CallSide;

    fn turn(id: u32, side: CallSide, at: f64, text: &str) -> LiveCallTurn {
        LiveCallTurn {
            id,
            side,
            text: text.into(),
            at,
            name: None,
        }
    }

    fn call() -> Vec<LiveCallTurn> {
        vec![
            turn(0, CallSide::You, 5.0, "Shall we start with the budget?"),
            turn(1, CallSide::Them, 72.0, "The budget is 4.2 lakh for March."),
            LiveCallTurn {
                name: Some("Priya".into()),
                ..turn(2, CallSide::Them, 760.0, "I will send the deck by Friday.")
            },
        ]
    }

    #[test]
    fn every_line_goes_with_its_time_and_who_said_it() {
        let asked = question("  what is the budget? ", &call(), 800.0, &|_| true).unwrap();
        assert_eq!(asked.read_from, None);
        assert!(
            asked
                .prompt
                .system
                .contains("The person asks: what is the budget?")
        );
        assert!(
            asked
                .prompt
                .user
                .contains("[00:05] You: Shall we start with the budget?")
        );
        assert!(
            asked
                .prompt
                .user
                .contains("[01:12] Them: The budget is 4.2 lakh")
        );
        assert!(
            asked
                .prompt
                .user
                .contains("[12:40] Priya: I will send the deck")
        );
        assert_eq!(asked.prompt.response_tokens, ANSWER_TOKENS);
        // It knows when now is, so "what did I miss" is about the newest lines.
        let whole = format!("{}\n{}", asked.prompt.system, asked.prompt.user);
        assert!(whole.contains("it is now 13:20 into the call"), "{whole}");
    }

    #[test]
    fn the_newest_lines_that_fit_go_and_the_answer_says_from_when() {
        // Fits only without the first line.
        let fits = |p: &MeetingPrompt| !p.user.contains("Shall we start");
        let asked = question("budget?", &call(), 800.0, &fits).unwrap();
        assert_eq!(asked.read_from, Some(72.0));
        assert!(asked.prompt.user.contains("4.2 lakh"));
        assert_eq!(
            answer("At 01:12 they said 4.2 lakh.", &asked).unwrap(),
            "At 01:12 they said 4.2 lakh.\n\n(Read from 01:12 on: the call so far is too long for the model.)"
        );
    }

    #[test]
    fn nothing_to_ask_about_says_why() {
        assert_eq!(
            question("budget?", &[], 800.0, &|_| true).unwrap_err(),
            "Nothing has been said yet."
        );
        assert_eq!(
            question(" ", &call(), 800.0, &|_| true).unwrap_err(),
            "Type a question."
        );
        assert!(question("budget?", &call(), 800.0, &|_| false).is_err());
    }
}
