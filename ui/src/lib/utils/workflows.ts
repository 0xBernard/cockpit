import type { TriggerDef, WorkflowSummary } from '$lib/types/cockpit';

export function filterWorkflows(workflows: WorkflowSummary[], query: string) {
  const terms = query.trim().toLowerCase().split(/\s+/);
  if (!terms[0]) return workflows;
  return workflows.filter((workflow) => {
    const text = [
      workflow.id, workflow.title, workflow.description,
      ...(workflow.steps ?? []).flatMap((step) => [step.id, step.title, step.skill])
    ].join(' ').toLowerCase();
    return terms.every((term) => text.includes(term));
  });
}

// A project workflow can shadow a global one with the same ID after a refresh.
export function findWorkflow(
  workflows: WorkflowSummary[], id: string, scope: string, workspaceId: string
) {
  return workflows.find((wf) => wf.id === id && (wf.scope ?? 'global') === scope &&
    (scope !== 'workspace' || wf.workspace_id === workspaceId));
}

// Managed triggers retain a minute fallback in TOML. The daemon uses the
// seconds interval when configured, so show that interval in every editor.
export function triggerInterval(trigger: Pick<TriggerDef, 'every_minutes' | 'managed_poll_seconds'>) {
  return trigger.managed_poll_seconds == null
    ? String(trigger.every_minutes) + 'm'
    : String(trigger.managed_poll_seconds) + 's';
}
