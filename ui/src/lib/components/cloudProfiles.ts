import type { ProviderProfile } from '$lib/types/cockpit';

export function isCloudProfile(p: ProviderProfile): boolean {
  if (p.transport !== 'openai_compat' || !p.is_builtin) return false;
  const url = p.base_url?.replace(/\/+$/, '');
  return (p.id === 'ollama-cloud' && url === 'https://ollama.com/v1') ||
    (p.id === 'opencode-go' && url === 'https://opencode.ai/inference/go/v1');
}

export type CloudStatus = { saved: boolean; legacy: boolean };
export type CloudAction = 'connect' | 'import' | 'forget';
type Operation = CloudAction | 'finish_import' | 'status';

export async function changeKey(
  provider: ProviderProfile, action: CloudAction, key: string | null,
  native: (action: Operation, key?: string | null) => Promise<CloudStatus>,
  configure: (id: string, patch: { enabled: boolean; api_key_file: string; api_key_env: string; model_catalog: string[] }) => Promise<void>,
  refresh: (id: string) => Promise<void>
) {
  if (!isCloudProfile(provider)) throw new Error('Unknown cloud destination.');
  const id = provider.id;
  const enabled = action !== 'forget';
  // The key only goes to the native command. Never put it on a reactive
  // provider object or in the daemon settings, even temporarily.
  await native(action, action === 'connect' ? key : null);
  const settings = { enabled, api_key_file: '', api_key_env: '', model_catalog: [] };
  try {
    await configure(id, settings);
  } catch {
    throw new Error(enabled
      ? 'The key was saved. Could not activate this profile. Retry setup.'
      : 'The saved key was removed, but the provider could not be disabled.');
  }
  Object.assign(provider, settings, {
    api_key_file: undefined, api_key_env: undefined, models: [],
    health: { ...provider.health, reachable: false, authenticated: null, message: null }
  });
  if (!enabled) return;
  try {
    await refresh(id);
    if (!provider.health.reachable || !provider.health.authenticated || !provider.models.length) {
      throw new Error();
    }
  } catch {
    throw new Error('Key saved. Could not verify the active connection. Retry setup.');
  }
  if (action === 'import') await native('finish_import');
}
