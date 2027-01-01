import type { InstructionDoc, WorkflowDefinition } from './types/cockpit';
import { concreteId, retiredId, selectionError } from '../../../scripts/model-policy.mjs';

export { concreteId, policyError, providerId, requireSelection, retiredId, selectionError } from '../../../scripts/model-policy.mjs';

type Provider = {
  id: string;
  name?: string;
  display_name?: string;
  transport?: string;
  binary?: string | null;
  base_url?: string | null;
  model_catalog?: string[] | null;
};

export function allowedProvider(p: Provider) {
  const binary = p.binary?.trim().replaceAll('\\', '/');
  let hostname;
  if (p.base_url && URL.canParse(p.base_url)) hostname = new URL(p.base_url).hostname;
  return ![p.id, p.name, p.display_name, p.transport, p.base_url, hostname, binary?.split('/').pop()].some(retiredId)
    && !/(?:^|\/)(?:\.?claude|claude-code|@anthropic-ai)\//i.test(binary ?? '');
}

export function allowedConfig(p: Provider) {
  return allowedProvider(p) && (p.model_catalog ?? []).every(concreteId);
}

// A denied display label can hide behind an otherwise opaque ID. Remember
// those IDs on this connection even when a later catalog supplies no labels.
export class ModelCatalog {
  private aliases = new Map<string, Set<string>>();

  filter<T extends { provider_id: string; model_id: string; display_name: string }>(
    provider: string, models: T[], catalog: string[] = []
  ) {
    const rejected = this.aliases.get(provider) ?? new Set<string>();
    for (const m of models) {
      if (retiredId(m.provider_id) || retiredId(m.display_name)) rejected.add(m.model_id.trim().toLowerCase());
    }
    this.aliases.set(provider, rejected);
    const allowed = (id: string) => concreteId(id) && !rejected.has(id.trim().toLowerCase());
    return { models: models.filter(m => allowed(m.model_id)), catalog: catalog.filter(allowed) };
  }
}

export function allowedInstruction(doc: InstructionDoc) {
  return /(?:^|[\\/])AGENTS\.md$/.test(doc.path) && doc.label.endsWith('AGENTS.md');
}

// Inheritance and tier resolution are valid in editable definitions. Check
// explicit pins before a provider role or launch lock can supersede them.
export function requirePins(provider?: string | null, model?: string | null) {
  if (retiredId(provider) || (model && !concreteId(model))) throw Error(selectionError);
}

export function checkWorkflow(def?: WorkflowDefinition) {
  if (!def) return;
  requirePins(def.trigger?.provider, def.trigger?.model);
  requirePins(def.review_fallback?.provider, def.review_fallback?.model);
  for (const step of def.steps) {
    if (step.kind === 'skill') requirePins(step.provider, step.model);
  }
}
