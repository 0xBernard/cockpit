// Client-side checks for routing metadata only. The worker validates resolved
// models, local executables and stored assignments independently.
const joinedAliases = new Set([
  'claudecli', 'claudecode', 'claudework', 'claudepersonal',
  'personalclaude', 'workclaude', 'anthropicclaude', 'anthropiccli'
]);

/** @param {unknown} value */
export function retiredId(value) {
  return typeof value === 'string' && value.toLowerCase().split(/[^a-z0-9]+/).some(part =>
    joinedAliases.has(part) || /^(?:claude|anthropic|opus|sonnet|haiku|fable)(?:$|\d)/.test(part)
  );
}

/** @param {unknown} value */
export function providerId(value) {
  return typeof value === 'string' && !!value.trim() && !retiredId(value);
}

/** @param {unknown} value */
export function concreteId(value) {
  if (typeof value !== 'string' || value.trim().startsWith('-') || retiredId(value)) return false;
  const leaf = value.split('/').at(-1)?.trim().toLowerCase();
  return !!leaf && leaf !== 'default' && leaf !== 'auto';
}

/** @param {unknown} provider @param {unknown} model */
export function requireSelection(provider, model) {
  if (!providerId(provider) || !concreteId(model)) throw Error(selectionError);
}

export const selectionError = 'Choose a supported provider and model.';
export const policyError = 'This worker could not confirm model safety checks. Update the worker and refresh before starting or resuming work.';
