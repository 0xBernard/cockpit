//! Sequence ordinary Cockpit workflows, saving one local branch per completed plan.
//! The workflow engine owns providers, skills, checks, retries and decisions.
mod controller;
mod definition;
mod execute;
mod git;
mod storage;
pub(crate) use controller::repository_id;
pub use controller::Controller;
pub(crate) use definition::Journal;
pub use definition::{Item, ItemResult, Mode, Preview, Request, Run, StageModel, Submission};
pub(crate) use git::{review_diff, stack_git, validate_scope, whole_project};

#[cfg(test)]
mod tests;
