//! Stacked pull requests: one whose base branch is another open one's
//! head. Merging a stack merges it from the bottom, each onto the branch
//! the bottom one targets; rebasing it brings each onto the one below.

use std::path::Path;

use orbit_proto::*;

use super::{Forge, ForgeConfig, ForgeError, MAX_LIST, MergeRequest};
use crate::git::Git;

/// The open pull request `pr` is stacked on (its base is that one's head).
pub fn parent<'a>(prs: &'a [PullRequest], pr: &PullRequest) -> Option<&'a PullRequest> {
    prs.iter().find(|p| p.number != pr.number && p.state.is_open() && !p.cross_repo && p.head == pr.base)
}

/// The stack under `top`, bottom first and ending at `top`; just `top`
/// when it isn't stacked. Cycles stop where they repeat.
pub fn chain(prs: &[PullRequest], top: u64) -> Vec<PullRequest> {
    let Some(mut current) = prs.iter().find(|p| p.number == top) else { return Vec::new() };
    let mut chain = vec![current.clone()];
    while let Some(below) = parent(prs, current) {
        if chain.iter().any(|p| p.number == below.number) {
            break;
        }
        chain.push(below.clone());
        current = below;
    }
    chain.reverse();
    chain
}

/// `#1, #2 and #3`.
fn numbers(prs: &[u64], sigil: &str) -> String {
    let names: Vec<String> = prs.iter().map(|n| format!("{sigil}{n}")).collect();
    match names.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

impl Forge {
    async fn stack(&self, config: &ForgeConfig, git: &Git, path: &Path, number: u64) -> Result<Vec<PullRequest>, ForgeError> {
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        let open = host.pull_requests(PrFilter::Open, MAX_LIST).await?;
        let chain = chain(&open, number);
        if chain.len() < 2 {
            return Err(ForgeError::NotConfigured("This pull request isn’t stacked on another open one.".into()));
        }
        Ok(chain)
    }

    /// Merges the stack under `number`, bottom first, each onto the branch
    /// the bottom one targets. Stops at the first failure and says how far
    /// it got.
    pub async fn merge_stack(
        &self,
        config: &ForgeConfig,
        git: &Git,
        path: &Path,
        number: u64,
        method: MergeMethod,
        remove_credits: bool,
    ) -> Result<String, ForgeError> {
        let chain = self.stack(config, git, path, number).await?;
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        let sigil = at.repo.kind.review_sigil();
        let base = chain[0].base.clone();
        let mut merged = Vec::new();
        for pr in &chain {
            let step = async {
                if pr.base != base {
                    host.retarget(pr.number, &base).await?;
                }
                host.merge(MergeRequest {
                    number: pr.number,
                    method,
                    delete_branch: false,
                    head: pr.head.clone(),
                    cross_repo: pr.cross_repo,
                    remove_credits,
                    ..Default::default()
                })
                .await
            };
            if let Err(e) = step.await {
                self.invalidate(&at.root);
                let done = if merged.is_empty() { String::new() } else { format!("Merged {}; ", numbers(&merged, sigil)) };
                return Err(ForgeError::Failed(format!("{done}{sigil}{} didn’t merge: {e}", pr.number)));
            }
            merged.push(pr.number);
        }
        self.invalidate(&at.root);
        Ok(format!("Merged {} into {base}.", numbers(&merged, sigil)))
    }

    /// Rebases each pull request of the stack onto the one below, bottom
    /// first.
    pub async fn rebase_stack(&self, config: &ForgeConfig, git: &Git, path: &Path, number: u64) -> Result<String, ForgeError> {
        let chain = self.stack(config, git, path, number).await?;
        let at = self.locate(git, path).await?;
        let host = self.host(config, &at).await?;
        let sigil = at.repo.kind.review_sigil();
        let mut done = Vec::new();
        for pr in &chain {
            if let Err(e) = host.update(pr.number, PrAction::RebaseBranch, String::new()).await {
                self.invalidate(&at.root);
                let so_far = if done.is_empty() { String::new() } else { format!("Rebased {}; ", numbers(&done, sigil)) };
                return Err(ForgeError::Failed(format!("{so_far}{sigil}{} didn’t rebase: {e}", pr.number)));
            }
            done.push(pr.number);
        }
        self.invalidate(&at.root);
        Ok(format!("Rebased {}.", numbers(&done, sigil)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(number: u64, head: &str, base: &str) -> PullRequest {
        PullRequest { number, head: head.into(), base: base.into(), ..Default::default() }
    }

    #[test]
    fn a_stack_reads_bottom_first() {
        let prs = vec![pr(3, "c", "b"), pr(1, "a", "main"), pr(2, "b", "a"), pr(9, "z", "main")];
        let chain: Vec<u64> = chain(&prs, 3).iter().map(|p| p.number).collect();
        assert_eq!(chain, vec![1, 2, 3]);
        assert_eq!(super::chain(&prs, 9).len(), 1);
        assert_eq!(parent(&prs, &prs[0]).map(|p| p.number), Some(2));
        assert!(parent(&prs, &prs[1]).is_none());
        // A cycle doesn't loop.
        let cycle = vec![pr(1, "a", "b"), pr(2, "b", "a")];
        assert_eq!(super::chain(&cycle, 1).len(), 2);
        assert_eq!(numbers(&[1, 2, 3], "#"), "#1, #2 and #3");
    }
}
