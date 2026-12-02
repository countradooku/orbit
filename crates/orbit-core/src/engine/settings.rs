//! Settings in the engine: persisted like the thread defaults, applied where
//! they matter (provider binaries and environment, the git layer), kept out
//! of the orchestrator's main file.

use std::path::{Path, PathBuf};

use orbit_proto::*;

use super::orchestrator::{CommandResult, Orchestrator};
use crate::git::{Git, GitConfig};

impl Orchestrator {
    /// Replaces the settings and applies what changed. Sessions already
    /// running keep the binary and environment they started with; the next
    /// session of each thread uses the new ones.
    pub(crate) fn update_settings(&mut self, settings: Settings) -> CommandResult {
        // A managed policy's locked values win over the update.
        let settings = self.policy.enforce(settings.sanitized());
        if *self.store.settings() == settings {
            return Ok(Reply::Done);
        }
        let old = self.store.settings().clone();
        self.emit(Event::SettingsChanged(Box::new(settings)));
        self.apply_settings(&old);
        Ok(Reply::Done)
    }

    pub(crate) fn apply_settings(&mut self, old: &Settings) {
        if old.labs.linked_environments != self.store.settings().labs.linked_environments {
            self.mark_linked();
        }
        let new = self.store.settings();
        let git_changed = (&old.workspace.worktree_root, &old.advanced, old.new_projects.start_from_origin)
            != (&new.workspace.worktree_root, &new.advanced, new.new_projects.start_from_origin);
        let retention_changed = old.usage_history.retention_days != new.usage_history.retention_days;
        if git_changed {
            self.git = Git::new(git_config(self.store.dir(), new));
        }
        if retention_changed {
            self.usage_retention();
        }
        let new = self.store.settings();
        let changed: Vec<ProviderKind> =
            ProviderKind::ALL.into_iter().filter(|&kind| old.provider(kind) != new.provider(kind)).collect();
        for &kind in &changed {
            self.probe_provider(kind);
        }
        // Instances added or changed (of runtimes not re-probed above), and
        // instances removed, which leave the provider list.
        let new_i = self.store.settings().agents.instances.clone();
        let (old_i, new_i) = (&old.agents.instances, &new_i);
        if old_i != new_i {
            let added: Vec<ProviderInstance> = new_i
                .iter()
                .filter(|i| !changed.contains(&i.kind) && !old_i.contains(i))
                .cloned()
                .collect();
            for instance in &added {
                if let Some(effective) = crate::provider::presets::find(new_i, &instance.id) {
                    self.probe_instance(&effective);
                }
            }
            // Switched off: out of the provider list (and so the model
            // picker), keeping its custom models and secrets.
            let off: Vec<String> = new_i
                .iter()
                .filter(|i| !i.enabled && !old_i.iter().any(|o| o.id == i.id && !o.enabled))
                .map(|i| i.id.clone())
                .collect();
            for id in off {
                if crate::provider::presets::find(new_i, &id).is_none() {
                    self.set_provider(ProviderInfo { instance: id, ..Default::default() });
                }
            }
            let gone: Vec<String> = old_i.iter().filter(|o| !new_i.iter().any(|n| n.id == o.id)).map(|o| o.id.clone()).collect();
            for id in gone {
                // A removed override of a preset goes back to the preset.
                match crate::provider::presets::find(new_i, &id) {
                    Some(preset) => self.probe_instance(&preset),
                    None => {
                        self.forget_instance_extras(&id);
                        self.set_provider(ProviderInfo { instance: id, ..Default::default() })
                    }
                }
            }
        }
    }
}

/// The git layer's configuration for `data_dir` under `settings`.
pub(crate) fn git_config(data_dir: &Path, settings: &Settings) -> GitConfig {
    let mut cfg = GitConfig::new(data_dir);
    let path = |s: &str| (!s.is_empty()).then(|| PathBuf::from(s));
    cfg.worktree_root = path(&settings.workspace.worktree_root);
    cfg.git = path(&settings.advanced.git_binary);
    cfg.gh = path(&settings.advanced.gh_binary);
    cfg.max_untracked_file = u64::from(settings.advanced.checkpoint_file_limit_mb) * 1024 * 1024;
    cfg.worktrees_from_origin = settings.new_projects.start_from_origin;
    cfg
}


