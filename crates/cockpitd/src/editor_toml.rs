use toml_edit::{DocumentMut, Item, Table};

/// Visual edits regenerate the schema's values. Copy only the comments and spacing
/// from the previous source so edits can't be undone by stale TOML.
pub(crate) fn with_comments(formatted: String, source: Option<&str>) -> String {
    let Some(source) = source.filter(|s| s.contains('#')) else {
        return formatted;
    };
    let (Ok(previous), Ok(mut next)) = (
        source.parse::<DocumentMut>(),
        formatted.parse::<DocumentMut>(),
    ) else {
        return formatted;
    };
    copy_comments(previous.as_table(), next.as_table_mut());
    next.set_trailing(previous.trailing().clone());
    next.to_string()
}

fn copy_comments(previous: &Table, next: &mut Table) {
    *next.decor_mut() = previous.decor().clone();
    for (mut key, item) in next.iter_mut() {
        let Some((old_key, old_item)) = previous.get_key_value(key.get()) else {
            continue;
        };
        *key.leaf_decor_mut() = old_key.leaf_decor().clone();
        match (old_item, item) {
            (Item::Value(before), Item::Value(after)) => {
                *after.decor_mut() = before.decor().clone();
            }
            (Item::Table(before), Item::Table(after)) => copy_comments(before, after),
            (Item::ArrayOfTables(before), Item::ArrayOfTables(after)) => {
                // Follow a moved step by ID, not its old position.
                for step in after.iter_mut() {
                    let Some(id) = step.get("id").and_then(Item::as_str) else {
                        continue;
                    };
                    if let Some(original) = before
                        .iter()
                        .find(|t| t.get("id").and_then(Item::as_str) == Some(id))
                    {
                        copy_comments(original, step);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_edits_keep_comments_with_their_steps_and_apply_new_values() {
        let source = r#"# release plan
title = "Old" # public title
[trigger.on_start_failure]
command = "echo old" # fallback

[[steps]] # first step
id = "a"
[[steps]]
id = "b"
# end
"#;
        let updated = r#"title = "New"
[trigger.on_start_failure]
command = "echo new"
[[steps]]
id = "b"
[[steps]]
id = "a"
"#;
        let result = with_comments(updated.into(), Some(source));
        let doc = result.parse::<DocumentMut>().unwrap();
        assert_eq!(doc["title"].as_str(), Some("New"));
        assert_eq!(doc["steps"][0]["id"].as_str(), Some("b"));
        assert!(result.starts_with("# release plan"));
        assert!(result.contains(r#""New" # public title"#));
        assert!(result.contains(r#""echo new" # fallback"#));
        assert!(result.contains("[[steps]] # first step\nid = \"a\""));
        assert!(result.ends_with("# end\n"));
    }
}
