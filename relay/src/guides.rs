//! What `wb_guide` answers: a guide for each use case, from `relay/guides/`. A tool result
//! reaches the client whole, where long server instructions are cut.

/// `(use case, guide)`, by name. The first line of a guide is `# name: when to take it`.
pub const GUIDES: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/guides.rs"));

/// The guide `use_case` names, whole; with none, the list. An error names the use cases.
pub fn answer(use_case: Option<&serde_json::Value>) -> Result<String, String> {
    use serde_json::Value;
    let names = || {
        let all: Vec<&str> = GUIDES.iter().map(|g| g.0).collect();
        all.join(", ")
    };
    match use_case {
        None | Some(Value::Null) => {
            let mut said = String::from(
                "Use cases. Call wb_guide {use_case} for the one that fits, and read it before you draw.\n",
            );
            for (_, text) in GUIDES {
                let line = text.lines().next().unwrap_or("");
                said.push_str("- ");
                said.push_str(line.trim_start_matches("# "));
                said.push('\n');
            }
            Ok(said)
        }
        Some(Value::String(s)) => GUIDES
            .iter()
            .find(|g| g.0 == s)
            .map(|g| g.1.to_string())
            .ok_or_else(|| format!("use_case: no guide of that name; there are {}", names())),
        _ => Err(format!("use_case: give one of {}", names())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn each_guide_is_one_screen_and_says_when_to_take_it() {
        let names: Vec<&str> = GUIDES.iter().map(|g| g.0).collect();
        for n in ["architecture", "document", "ribbon", "writing"] {
            assert!(names.contains(&n), "{n} missing from {names:?}");
        }
        for (name, text) in GUIDES {
            assert!(text.chars().count() <= 4096, "{name}: too long");
            let first = text.lines().next().unwrap_or("");
            assert!(first.starts_with(&format!("# {name}: ")), "{name}: {first}");
        }
    }

    #[test]
    fn no_guide_names_anything_local() {
        for (name, text) in GUIDES {
            for word in crate::instructions::LOCAL_WORDS {
                assert!(!text.contains(word), "{name}: {word}");
            }
        }
    }

    #[test]
    fn the_list_and_the_whole_guide() {
        let list = answer(None).unwrap();
        for (name, text) in GUIDES {
            assert!(list.contains(&format!("- {name}: ")), "{list}");
            assert_eq!(answer(Some(&json!(name))).unwrap(), *text);
        }
        assert_eq!(answer(Some(&Value::Null)).unwrap(), list);
        for bad in [json!("nothing"), json!(3)] {
            let e = answer(Some(&bad)).unwrap_err();
            assert!(e.contains("document"), "{e}");
        }
    }
}
