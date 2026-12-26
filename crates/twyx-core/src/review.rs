//! Agents as reviewers: the prompt that tells one what to review and how to
//! leave its findings.

use crate::text;
use crate::tuning::REVIEW_PROMPT_FILES;

/// A reviewer's prompt: what changed since `base`, the merge-base with the
/// base branch, how to leave a finding, and the user's own line.
pub fn prompt(base: &str, branch: &str, files: &[String], line: &str) -> String {
    let mut prompt = format!(
        "Review the changes of this Git worktree since commit {base}, where its branch left {branch}. `git diff {base}` shows the changes to tracked files; read new files whole.\n\nChanged files:\n"
    );
    for file in files.iter().take(REVIEW_PROMPT_FILES) {
        prompt.push_str(&format!("- {}\n", text::honest(file).replace('\n', " ")));
    }
    if let Some(more) = files
        .len()
        .checked_sub(REVIEW_PROMPT_FILES)
        .filter(|more| *more > 0)
    {
        prompt.push_str(&format!(
            "- and {more} more: `git diff --name-only {base}` and `git status --short` list them\n"
        ));
    }
    prompt.push_str(
        "\nLook for errors in what the changes do. Leave each finding as a note on the lines it is about, one command per finding, with the path as listed above and the line numbers of the file as it is now:\n\
         twyx review note add <path> --lines <first>-<last> --text \"<what is wrong, and why>\"\n\
         `twyx review note list` prints the notes that are there.\n\n\
         Report only what you checked. When nothing is wrong, leave no note. The user reads your notes and decides on each one.\n\
         Do not change, stage or commit any file.",
    );
    let line = line.trim();
    if !line.is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(line);
    }
    prompt
}

/// What a reviewer's end says: its findings, and whether the source changed
/// while it ran.
pub fn summary(findings: usize, changed: bool) -> String {
    let count = match findings {
        0 => "no findings".to_owned(),
        1 => "1 finding".to_owned(),
        count => format!("{count} findings"),
    };
    if changed {
        format!("{count}; the source changed during the review")
    } else {
        count
    }
}
