//! The parser of the replay string, with hostile strings.

#![no_main]

use brownout::{Replay, Step};
use libfuzzer_sys::fuzz_target;

/// The string with no leading zero in the numbers after the last `@`.
fn without_leading_zeros(text: &str) -> String {
    let (name, rest) = text.rsplit_once('@').expect("a replay string has an @");
    let mut result = format!("{name}@");
    for part in rest.split_inclusive([':', '+', '.']) {
        let word = part.trim_end_matches([':', '+', '.']);
        let end = &part[word.len()..];
        if !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_digit()) {
            let short = word.trim_start_matches('0');
            result.push_str(if short.is_empty() { "0" } else { short });
        } else {
            result.push_str(word);
        }
        result.push_str(end);
    }
    result
}

fuzz_target!(|text: &str| {
    if let Ok(step) = text.parse::<Step>() {
        assert_eq!(step.to_string().parse(), Ok(step));
    }
    match text.parse::<Replay>() {
        Ok(replay) => {
            let shown = replay.to_string();
            assert_eq!(shown.parse(), Ok(replay.clone()), "{shown:?}");
            // The parser accepts no other spelling than this one.
            assert_eq!(shown, without_leading_zeros(text));
            assert!(replay.case.cut.operation > 0);
            assert!(replay.case.then.is_none_or(|step| step.operation > 0));
        }
        Err(error) => assert!(!error.to_string().is_empty()),
    }
});
