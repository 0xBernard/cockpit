//! Sequence ordinary Cockpit workflows, saving one local branch per completed plan.
//! The workflow engine owns providers, skills, checks, retries and decisions.
mod controller;
mod definition;
mod execute;
mod git;
pub use controller::Controller;
pub(crate) use git::{review_diff, stack_git};
pub(crate) use definition::Journal;
pub use definition::{Item, ItemResult, Mode, Preview, Request, Run, StageModel, Submission};

#[cfg(test)]
mod tests;
