import { requirePins } from '$lib/modelPolicy';
import type { ReasoningEffort, WorkflowSummary } from '$lib/types/cockpit';
import type { LocalRunRequest, RunItem, RunMode } from '$lib/types/localRuns';

export const modeLabels: Record<RunMode, string> = {
  linked: 'Stacked branches', independent: 'Independent branches', read_only: 'Read-only'
};
export const efforts = ['low', 'medium', 'high', 'xhigh'] as const;
export type Source = { title: string; text: string };
export type Mapping = {
  split: 'whole' | 'heading' | 'checkbox' | 'separator';
  level: number;
  separator: string;
  group: 'items' | 'steps';
};

export function titleOf(brief: string) {
  return Array.from(brief.trim().split('\n')[0].replace(/^#{1,6}\s+/, '')).slice(0, 60).join('');
}

// Parse the selected boundaries locally. Never infer an executable setting from a file.
function splitBrief(text: string, mapping: Mapping): { intro: string; parts: string[] } {
  if (mapping.split === 'whole') return { intro: '', parts: [text] };
  if (mapping.split === 'separator' && !mapping.separator.trim()) throw Error('Enter a separator.');
  const intro: string[] = [];
  const parts: string[][] = [];
  let bucket: string[] | undefined = mapping.split === 'separator' ? [] : intro;
  if (bucket !== intro) parts.push(bucket);
  let fence = '';
  for (const line of text.split(/\r?\n/)) {
    const marker = line.match(/^ {0,3}(`{3,}|~{3,})(.*)$/);
    if (fence) {
      if (marker && marker[1].startsWith(fence) && !marker[2].trim()) fence = '';
    } else if (marker) {
      fence = marker[1];
    } else if (mapping.split === 'separator' && line.trim() === mapping.separator.trim()) {
      parts.push(bucket = []);
      continue;
    } else if (mapping.split === 'heading' && line.match(/^ {0,3}(#{1,6})\s+\S/)?.[1].length === mapping.level) {
      parts.push(bucket = []);
    } else if (mapping.split === 'checkbox') {
      const box = line.match(/^\s*(?:[-+*]|\d+\.)\s+\[([ xX])\]\s*(.*)$/);
      if (box) {
        if (box[1] === ' ') parts.push(bucket = [box[2]]);
        else bucket = undefined;
        continue;
      }
    }
    bucket?.push(line);
  }
  if (fence) throw Error('Close the code block before splitting this text.');
  const result = parts.map(p => p.join('\n').trim());
  if (!result.length || (mapping.split === 'separator' && result.length === 1) || result.some(p => !p))
    throw Error('No matching split or an empty section. Adjust the format or keep each input together.');
  return { intro: intro.join('\n').trim(), parts: result };
}

export function makeItems(sources: Source[], mapping: Mapping): RunItem[] {
  const items: RunItem[] = [];
  let steps = 0;
  let bytes = 0;
  for (const { title, text } of sources) {
    if (!text.trim()) throw Error('Paste a plan or remove empty plans.');
    const { intro, parts } = splitBrief(text, mapping);
    const grouped = mapping.group === 'steps' || mapping.split === 'whole';
    steps += parts.length;
    if (steps > 100 || items.length + (grouped ? 1 : parts.length) > 32)
      throw Error('Reduce the selection to 32 plans and 100 sections or fewer.');
    const briefs = parts.map(part => {
      const brief = intro ? intro + '\n\n' + part : part;
      bytes += new TextEncoder().encode(brief).length;
      if (bytes > 256 * 1024) throw Error('Keep the inputs below 256 KiB. Shared introductions count for every section.');
      return brief;
    });
    if (grouped) items.push({ title: title.trim() || titleOf(text), steps: briefs });
    else parts.forEach((part, i) => items.push({ title: titleOf(part), steps: [briefs[i]] }));
  }
  return items;
}

export function schedule(start: string, last: string, stop: string, now = Date.now()) {
  const [start_at, last_start, stop_at] = [start, last, stop].map(value => {
    const d = new Date(value);
    // Date silently rolls nonexistent local times forward during daylight saving changes.
    if (!value || !Number.isFinite(+d) || new Date(+d - d.getTimezoneOffset() * 60_000).toISOString().slice(0,16) !== value)
      throw Error('Choose three valid local dates and times.');
    return +d / 1000;
  });
  if (start_at <= now / 1000 || last_start < start_at || stop_at <= last_start)
    throw Error('Choose a future start, a last start at or after it, then a later hard stop.');
  return { start_at, last_start, stop_at };
}

export function dateTime(seconds: number) {
  return new Date(seconds * 1000).toLocaleString(undefined, {
    year: 'numeric', month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit', timeZoneName: 'short'
  });
}

export function defaults() {
  const mapping: Mapping = { split: 'whole', level: 2, separator: '---', group: 'items' };
  return {
    mapping, mode: 'linked' as RunMode, provider_id: '', model_id: '',
    reasoning_effort: '' as ReasoningEffort | '', timeout_minutes: 240, minFreeMiB: '',
    branch_prefix: 'local', limitPaths: false, paths: ''
  };
}

export type Settings = ReturnType<typeof defaults>;
export type Preset = { name: string; settings: Settings };
export const presetKey = 'cockpit.localRuns.presets.v1';

export function editScope(settings: Settings): string[] {
  if (settings.mode === 'read_only') return [];
  // Empty lists are never permission to expand the scope. The project marker
  // is reserved for the explicit unrestricted setting.
  if (settings.limitPaths === false) return ['.'];
  const paths = settings.paths.split('\n').map(s => s.trim()).filter(Boolean);
  if (!paths.length || paths.includes('.'))
    throw Error('Enter a file or folder, or turn off “Only save changes from selected paths”.');
  return paths;
}

// Keep the text until validation so a malformed number cannot silently disable the check.
function minimumBytes(input = '') {
  if (typeof input !== 'string' || !/^[0-9]*$/.test(input.trim()))
    throw Error('Enter minimum free space as a whole number of MiB or leave it blank.');
  const bytes = Number(input) * 1024 ** 2;
  if (!Number.isSafeInteger(bytes)) throw Error('Choose a smaller minimum free space in MiB.');
  return bytes;
}

// Only named, reusable options are retained. Never persist prompts, commands, project IDs or schedules.
// Keep old options editable without ever applying a blocked route to a stack.
export function readPreset(name: string, settings: Settings): Preset {
  const { mode, mapping, timeout_minutes, minFreeMiB = '', branch_prefix, paths } = settings;
  minimumBytes(minFreeMiB);
  // The former fixed writer/reviewer cannot override the selected workflow.
  const { provider_id = '', model_id = '', reasoning_effort = '' } = settings;
  // Older presets required a path list. Keep that constraint even when
  // their paths are blank, so the user must fix them or explicitly opt out.
  const limitPaths = settings.limitPaths ?? true;
  if (typeof limitPaths !== 'boolean' || typeof name !== 'string' || !name.trim() || name.length > 64 || !Object.hasOwn(modeLabels, mode)
    || !['whole','heading','checkbox','separator'].includes(mapping.split) || !['steps','items'].includes(mapping.group)
    || !Number.isInteger(mapping.level) || mapping.level < 1 || mapping.level > 6 || typeof mapping.separator !== 'string'
    || typeof paths !== 'string' || typeof branch_prefix !== 'string'
    || typeof provider_id !== 'string' || typeof model_id !== 'string'
    || (reasoning_effort !== '' && !efforts.includes(reasoning_effort))
    || !Number.isInteger(timeout_minutes) || timeout_minutes < 1 || timeout_minutes > 1440)
    throw Error('Check preset name, options and limits.');
  const { split, level, separator, group } = mapping;
  return { name: name.trim(), settings: {
    mode, mapping: { split, level, separator, group }, provider_id, model_id, reasoning_effort,
    timeout_minutes, minFreeMiB: minFreeMiB.trim(), branch_prefix, limitPaths, paths: limitPaths ? paths : ''
  } };
}

export function preset(name: string, settings: Settings): Preset {
  requirePins(settings.provider_id, settings.model_id);
  return readPreset(name, settings);
}

export function workflowKey(workflow: WorkflowSummary) {
  return (workflow.scope ?? 'global') + '/' + workflow.id;
}

export function stackRequest(workspace: string, workflow: WorkflowSummary, sources: Source[], settings: Settings,
  scheduleWindow?: ReturnType<typeof schedule>, externalTaskId = ''): LocalRunRequest {
  requirePins(settings.provider_id, settings.model_id);
  if (externalTaskId.length > 128 || /[^!-~]/.test(externalTaskId))
    throw Error('Use up to 128 visible ASCII characters without spaces for the external task ID.');
  if (!workspace || (workflow.scope === 'workspace' && workflow.workspace_id !== workspace))
    throw Error('Choose a workflow from this project.');
  if (workflow.scope && !['workspace','global'].includes(workflow.scope)) throw Error('Unknown workflow scope.');
  if (workflow.trigger_input_step) throw Error('This workflow requires trigger data. Choose a workflow that accepts a goal.');
  const min_free_bytes = minimumBytes(settings.minFreeMiB);
  const timeout = scheduleWindow ? (scheduleWindow.stop_at - scheduleWindow.start_at) / 60 : settings.timeout_minutes;
  if (!Number.isInteger(timeout) || timeout < 1 || timeout > 1440)
    throw Error('Choose a time limit from one minute to one day.');
  return {
    workspace_id: workspace, workflow_id: workflow.id,
    ...(externalTaskId && { external_task_id: externalTaskId }),
    workflow_scope: workflow.scope === 'workspace' ? 'workspace' : 'global',
    items: makeItems(sources,settings.mapping), mode: settings.mode, allowed: editScope(settings),
    branch_prefix: settings.mode === 'read_only' ? 'local' : settings.branch_prefix,
    timeout_minutes: timeout,
    ...(min_free_bytes > 0 && { min_free_bytes }),
    ...(settings.provider_id && { provider_id: settings.provider_id }),
    ...(settings.model_id.trim() && { model_id: settings.model_id.trim() }),
    ...(settings.reasoning_effort && { reasoning_effort: settings.reasoning_effort }),
    ...scheduleWindow
  };
}
