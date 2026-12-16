use std::fs;
use std::path::Path;

use crate::error::CoreError;
use crate::store::validate_file_id;
use crate::types::Skill;

const MAX_SKILL_FILE_BYTES: u64 = 128 * 1024;
const MAX_INSTRUCTIONS_CHARS: usize = 32_000;

const BUNDLED: &[(&str, &str)] = &[
    (
        "builtin-code-review",
        r#"---
name: Code review
description: Review a diff or file for bugs, edge cases and security problems before it ships. Use when asked to review code, check a change, or find risks.
---

# Code review

Read the change and the code it touches before writing anything.

1. Find the files involved and read the surrounding code, not only the changed lines.
2. Look for real failures first: wrong logic on edge cases, missing error handling, data loss, path traversal, command or SQL injection, secret exposure, and broken callers or tests.
3. Check that the change does what was asked and nothing unrelated.
4. Report each finding with the file, line or function, what can go wrong, and a concrete fix. Separate confirmed bugs from open questions.
5. If nothing is wrong, say so plainly and name what you checked and what you did not check.

Do not pad the review with style preferences when there are no correctness findings."#,
    ),
    (
        "builtin-document-summary",
        r#"---
name: Document summary
description: Turn a long document, page or thread into a short, faithful brief with decisions, numbers and open questions. Use when asked to summarize, extract action items, or explain a document.
---

# Document summary

Read the whole source before summarizing. Use only facts in the source.

Return this structure:
1. One paragraph that says what the document is and its main point.
2. Key points as short bullets, keeping exact names, numbers, dates and constraints.
3. Decisions or action items, each with an owner and due date when the source states them.
4. Open questions or contradictions in the source.

Quote wording exactly when a phrase is load-bearing. Mark anything you inferred as an inference. If part of the source was unreadable or cut off, say which part."#,
    ),
    (
        "builtin-release-notes",
        r#"---
name: Release notes
description: Write clear release notes for a new version from commits, issues or changed files. Use when asked for a changelog, release notes or update announcement.
---

# Release notes

Collect the actual changes first: commits, diff, or release items. Do not invent features or version numbers.

Use this shape:

## Version X.Y.Z

One or two sentences on what changed for users and why it matters.

### Added
- New user-visible behavior, one line each.

### Changed
- Behavior that works differently now, including breaking changes and migration steps.

### Fixed
- Bugs fixed, stated by what the user experienced.

### Known limits
- Real limits, unsigned builds, provider or hardware constraints that still apply.

Keep internal refactors out unless they affect users. Name the source commit or tag when you write the notes."#,
    ),
];

fn bundled_skill(id: &str) -> Option<Skill> {
    BUNDLED.iter().find(|(slug, _)| *slug == id).map(|(slug, text)| parse_skill(slug, text, true))
}

pub fn seed_bundled(skills_dir: &Path) -> Result<(), CoreError> {
    for (id, text) in BUNDLED {
        let dir = skills_dir.join(id);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("SKILL.md"), text)?;
    }
    Ok(())
}

fn unquote(value: &str) -> String {
    let trimmed = value.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn parse_skill(id: &str, raw: &str, builtin: bool) -> Skill {
    let normalized = raw.replace("\r\n", "\n");
    let trimmed = normalized.trim_start_matches('\u{feff}');
    let mut name = String::new();
    let mut description = String::new();
    let mut body = trimmed.trim();
    let mut has_frontmatter = false;
    if let Some(rest) = trimmed.strip_prefix("---\n") {
        let end = rest.find("\n---").map(|idx| (idx, 4usize)).or_else(|| {
            rest.find("\n---\n").map(|idx| (idx, 5usize))
        });
        if let Some((idx, skip)) = end {
            has_frontmatter = true;
            let head = &rest[..idx];
            for line in head.lines() {
                let Some((key, value)) = line.split_once(':') else {
                    continue;
                };
                match key.trim().to_ascii_lowercase().as_str() {
                    "name" => name = unquote(value),
                    "description" => description = unquote(value),
                    _ => {}
                }
            }
            let after = &rest[idx + skip..];
            body = after.trim_start_matches('\n').trim_end();
        }
    }
    if name.is_empty() {
        name = id.to_string();
    }
    if description.is_empty() {
        description = body
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'))
            .unwrap_or("")
            .chars()
            .take(180)
            .collect();
    }
    if !has_frontmatter {
        body = trimmed.trim();
    }
    Skill {
        id: id.to_string(),
        name,
        description,
        instructions: body.to_string(),
        builtin,
    }
}

fn single_line(value: &str, max_chars: usize) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max_chars).collect()
}

fn render_skill(name: &str, description: &str, instructions: &str) -> String {
    format!(
        "---\nname: {}\ndescription: {}\n---\n\n{}\n",
        single_line(name, 80),
        single_line(description, 400),
        instructions.trim()
    )
}

pub fn list_skills(skills_dir: &Path) -> Vec<Skill> {
    let Ok(entries) = fs::read_dir(skills_dir) else {
        return Vec::new();
    };
    let mut skills: Vec<Skill> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(id) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if validate_file_id(id).is_err() {
            continue;
        }
        let file = path.join("SKILL.md");
        let Ok(meta) = fs::metadata(&file) else {
            continue;
        };
        if meta.len() > MAX_SKILL_FILE_BYTES {
            continue;
        }
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        let builtin = id.starts_with("builtin-") && bundled_skill(id).is_some();
        skills.push(parse_skill(id, &text, builtin));
    }
    skills.sort_by(|a, b| b.builtin.cmp(&a.builtin).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    skills
}

pub fn enabled_skills(skills_dir: &Path, ids: &[String]) -> Vec<Skill> {
    let all = list_skills(skills_dir);
    let mut out = Vec::new();
    for id in ids {
        if let Some(skill) = all.iter().find(|s| &s.id == id) {
            out.push(skill.clone());
        }
    }
    out
}

fn slugify(name: &str) -> String {
    let mut slug = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "skill".to_string()
    } else {
        slug.chars().take(36).collect()
    }
}

pub fn save_skill(skills_dir: &Path, name: &str, description: &str, instructions: &str) -> Result<Skill, CoreError> {
    let name = single_line(name, 200);
    if name.is_empty() || name.chars().count() > 80 {
        return Err(CoreError::InvalidInput("Skill name must be 1 to 80 characters.".to_string()));
    }
    let description = single_line(description, 800);
    if description.is_empty() || description.chars().count() > 400 {
        return Err(CoreError::InvalidInput("Skill description must be 1 to 400 characters.".to_string()));
    }
    let instructions = instructions.trim();
    if instructions.is_empty() {
        return Err(CoreError::InvalidInput("Write the skill instructions before saving.".to_string()));
    }
    if instructions.chars().count() > MAX_INSTRUCTIONS_CHARS {
        return Err(CoreError::InvalidInput(format!(
            "Skill instructions are limited to {MAX_INSTRUCTIONS_CHARS} characters so one skill cannot fill the context window."
        )));
    }
    let id = format!("{}-{}", slugify(&name), &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let dir = skills_dir.join(&id);
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("SKILL.md"), render_skill(&name, &description, instructions))?;
    Ok(parse_skill(&id, &render_skill(&name, &description, instructions), false))
}

pub fn delete_skill(skills_dir: &Path, id: &str) -> Result<(), CoreError> {
    validate_file_id(id)?;
    if bundled_skill(id).is_some() {
        return Err(CoreError::InvalidInput("Bundled skills cannot be deleted. Disable them instead.".to_string()));
    }
    let dir = skills_dir.join(id);
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_and_body() {
        let skill = parse_skill("demo", "---\nname: \"Demo skill\"\ndescription: Does a demo\n---\n\n# Steps\n\nDo it.", false);
        assert_eq!(skill.name, "Demo skill");
        assert_eq!(skill.description, "Does a demo");
        assert!(skill.instructions.starts_with("# Steps"));
    }

    #[test]
    fn saves_lists_and_deletes_custom_skills_but_keeps_bundled() {
        let dir = tempfile::tempdir().unwrap();
        seed_bundled(dir.path()).unwrap();
        let saved = save_skill(dir.path(), "My Skill", "Useful for tests", "Step one.").unwrap();
        let listed = list_skills(dir.path());
        assert_eq!(listed.len(), 4);
        assert!(listed.iter().any(|s| s.id == saved.id && !s.builtin));
        let enabled = enabled_skills(dir.path(), &[saved.id.clone(), "builtin-code-review".into()]);
        assert_eq!(enabled.len(), 2);
        delete_skill(dir.path(), &saved.id).unwrap();
        assert!(delete_skill(dir.path(), "builtin-code-review").is_err());
        assert!(delete_skill(dir.path(), "../settings").is_err());
        // A custom skill whose name starts with "builtin-" is not a bundled skill and can be deleted.
        let custom = save_skill(dir.path(), "builtin-test", "Custom skill with a tricky name", "Do it.").unwrap();
        assert!(custom.id.starts_with("builtin-"));
        delete_skill(dir.path(), &custom.id).unwrap();
        assert_eq!(list_skills(dir.path()).len(), 3);
    }

    #[test]
    fn rejects_empty_or_oversized_skill_input() {
        let dir = tempfile::tempdir().unwrap();
        assert!(save_skill(dir.path(), "", "d", "i").is_err());
        assert!(save_skill(dir.path(), "n", "", "i").is_err());
        assert!(save_skill(dir.path(), "n", "d", "   ").is_err());
        assert!(save_skill(dir.path(), "n", "d", &"x".repeat(MAX_INSTRUCTIONS_CHARS + 1)).is_err());
    }
}
