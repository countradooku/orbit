//! A fake `gh` for the mobile tests: a shell script answering from the
//! forge fixtures (`orbit-core/tests/fixtures/forge`) and pull request
//! JSON here, noting each call in `calls` beside it. Unix only.

/// A pull request as `gh pr view` prints it.
const PR_VIEW: &str = r#"{"number":7,"title":"Make search fast","author":{"login":"alice"},"state":"OPEN","isDraft":false,
 "headRefName":"feature","baseRefName":"main","url":"https://github.com/acme/widgets/pull/7",
 "createdAt":"2026-11-20T10:00:00Z","updatedAt":"2026-11-21T10:00:00Z","reviewDecision":"APPROVED",
 "additions":10,"deletions":2,"labels":[],"isCrossRepository":false,"body":"Speeds up **search**.",
 "headRefOid":"HEADSHA","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","autoMergeRequest":null,"changedFiles":3,
 "reviews":[{"author":{"login":"bob"},"state":"APPROVED","body":"Nice","submittedAt":"2026-11-21T09:00:00Z"}],
 "comments":[{"author":{"login":"carol"},"body":"Ship it","createdAt":"2026-11-21T09:30:00Z"}],
 "statusCheckRollup":[
  {"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE","workflowName":"CI",
   "detailsUrl":"https://github.com/acme/widgets/actions/runs/1/job/22","startedAt":"2026-11-21T10:00:00Z","completedAt":"2026-11-21T10:03:00Z"}]}"#;

const PR_LIST: &str = r#"[{"number":7,"title":"Make search fast","author":{"login":"alice"},"state":"OPEN","isDraft":false,
 "headRefName":"feature","baseRefName":"main","url":"https://github.com/acme/widgets/pull/7","updatedAt":"2026-11-21T10:00:00Z",
 "statusCheckRollup":[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE"}],
 "reviewDecision":"APPROVED","additions":10,"deletions":2,"labels":[{"name":"perf"}],"isCrossRepository":false}]"#;

/// A fake `gh` in `bin` answering from files there and noting each call
/// (and what came on stdin) in `bin/calls`.
pub fn fake_gh(bin: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    // From `crates/orbit-mobile` or from `apps/mobile`.
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixtures = ["../orbit-core/tests/fixtures/forge", "../../crates/orbit-core/tests/fixtures/forge"]
        .iter()
        .map(|p| manifest.join(p))
        .find(|p| p.is_dir())
        .expect("the forge fixtures");
    std::fs::create_dir_all(bin).unwrap();
    std::fs::write(bin.join("pr_view.json"), PR_VIEW).unwrap();
    std::fs::write(bin.join("pr_list.json"), PR_LIST).unwrap();
    std::fs::copy(fixtures.join("gh_issue_list.json"), bin.join("issue_list.json")).unwrap();
    std::fs::copy(fixtures.join("gh_issue_view.json"), bin.join("issue_view.json")).unwrap();
    let script = format!(
        r#"#!/bin/sh
dir="{dir}"
echo "$*" >> "$dir/calls"
case "$*" in
  *"auth status"*) printf 'github.com\n  ✓ Logged in to github.com account octo (keyring)\n  - Active account: true\n' ;;
  *"pr view 7"*) cat "$dir/pr_view.json" ;;
  *"pr diff 7"*) printf 'diff --git a/search.rs b/search.rs\nnew file mode 100644\n--- /dev/null\n+++ b/search.rs\n@@ -0,0 +1 @@\n+fn search() {{}}\n' ;;
  *"pr list"*) cat "$dir/pr_list.json" ;;
  *"repo view"*) printf '{{"mergeCommitAllowed":true,"squashMergeAllowed":true,"rebaseMergeAllowed":false}}' ;;
  *"pr merge 7"*|*"pr close 7"*) ;;
  *"pr comment 7"*|*"issue comment"*) cat >> "$dir/calls" ;;
  *"pulls/7/reviews"*) cat >> "$dir/calls"; printf '{{}}' ;;
  *"issue list"*) cat "$dir/issue_list.json" ;;
  *"issue view"*) cat "$dir/issue_view.json" ;;
  *"issue close"*|*"issue edit"*) ;;
  *) echo "fake gh: no rule for $*" >&2; exit 2 ;;
esac
"#,
        dir = bin.display()
    );
    let gh = bin.join("gh");
    std::fs::write(&gh, script).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    gh
}

