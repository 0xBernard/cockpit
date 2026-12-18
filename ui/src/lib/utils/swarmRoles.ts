export type Stage = 'coordinator' | 'worker' | 'verifier';

function unquoteToken(raw: string): string | null {
  if (!raw.startsWith('"')) return raw;
  try {
    return JSON.parse(raw) as string;
  } catch {
    return null;
  }
}

function quoteToken(value: string): string {
  return /^[a-zA-Z0-9_@.-]+$/.test(value) ? value : JSON.stringify(value);
}

// Only the leading options belong to the command. Never modify the user's task.
export function swarmOptions(command: string) {
  const prefix = /^\s*\/swarm(?:\s+|$)/.exec(command)?.[0] ?? '';
  const entries: { stage: Stage; name: string; start: number; end: number }[] = [];
  const flags = {
    readOnly: false,
    independentReview: false,
    permissionProfile: null as string | null,
    maxDepth: null as number | null,
    milestone: null as string | null
  };
  let index = prefix.length;
  const option =
    /--(?:read-only|independent-review|(?:coordinator|worker|verifier|permission-profile|max-depth|milestone)\s+(?:"(?:[^"\\]|\\.)*"|[^"\s]\S*))(?:\s+|$)/y;
  while (index < command.length) {
    option.lastIndex = index;
    const match = option.exec(command);
    if (!match) break;
    const token = match[0].trimEnd();
    if (token === '--read-only') {
      flags.readOnly = true;
    } else if (token === '--independent-review') {
      flags.independentReview = true;
    } else if (
      token.startsWith('--coordinator') ||
      token.startsWith('--worker') ||
      token.startsWith('--verifier')
    ) {
      const stage: Stage = token.startsWith('--coordinator')
        ? 'coordinator'
        : token.startsWith('--worker')
          ? 'worker'
          : 'verifier';
      const raw = token.slice(stage.length + 2).trimStart();
      const name = unquoteToken(raw);
      if (name === null) break;
      entries.push({ stage, name, start: index, end: option.lastIndex });
    } else if (token.startsWith('--permission-profile')) {
      const val = unquoteToken(token.slice('--permission-profile'.length).trimStart());
      if (val === null) break;
      flags.permissionProfile = val;
    } else if (token.startsWith('--max-depth')) {
      const val = unquoteToken(token.slice('--max-depth'.length).trimStart());
      if (val === null) break;
      const n = Number(val);
      if (Number.isFinite(n) && n >= 1) flags.maxDepth = n;
    } else if (token.startsWith('--milestone')) {
      const val = unquoteToken(token.slice('--milestone'.length).trimStart());
      if (val === null) break;
      flags.milestone = val;
    }
    index = option.lastIndex;
  }
  return { entries, flags, prefix, task: command.slice(index) };
}

export function toggleRole(command: string, stage: Stage, name: string) {
  const { entries, prefix } = swarmOptions(command);
  const matches = entries.filter((e) => e.stage === stage && e.name === name);
  if (matches.length) {
    for (const entry of matches.reverse()) {
      command = command.slice(0, entry.start) + command.slice(entry.end);
    }
    return command;
  }
  // Coordinator is a single role: remove any existing --coordinator before adding the new one.
  if (stage === 'coordinator') {
    const prevCoords = entries.filter((e) => e.stage === 'coordinator');
    for (const entry of prevCoords.reverse()) {
      command = command.slice(0, entry.start) + command.slice(entry.end);
    }
  }
  const basePrefix = /^\s*\/swarm(?:\s+|$)/.exec(command)?.[0] ?? prefix;
  const token = quoteToken(name);
  return basePrefix.trimEnd() + ' --' + stage + ' ' + token + ' ' + command.slice(basePrefix.length);
}

export function setSwarmFlag(
  command: string,
  flag: 'read-only' | 'independent-review',
  enabled: boolean
): string {
  const { prefix } = swarmOptions(command);
  const flagToken = `--${flag}`;
  const headEnd = command.length - swarmOptions(command).task.length;
  const head = command.slice(prefix.length, headEnd);
  const task = command.slice(headEnd);
  const cleanedHead = head
    .replace(new RegExp(`(?:^|\\s)${flagToken}(?=\\s|$)`, 'g'), ' ')
    .replace(/\s+/g, ' ')
    .trim();
  const base = prefix.trimEnd() || '/swarm';
  const parts = [base];
  if (cleanedHead) parts.push(cleanedHead);
  if (enabled) parts.push(flagToken);
  return parts.join(' ') + ' ' + task;
}

export function setSwarmValueOption(
  command: string,
  optName: 'permission-profile' | 'max-depth' | 'milestone',
  value: string | null
): string {
  const { prefix, task } = swarmOptions(command);
  const headEnd = command.length - task.length;
  const head = command.slice(prefix.length, headEnd);
  const optRegex = new RegExp(
    `(?:^|\\s)--${optName}\\s+(?:"(?:[^"\\\\]|\\\\.)*"|[^"\\s]\\S*)`,
    'g'
  );
  const cleanedHead = head.replace(optRegex, ' ').replace(/\s+/g, ' ').trim();
  const base = prefix.trimEnd() || '/swarm';
  const parts = [base];
  if (cleanedHead) parts.push(cleanedHead);
  const trimmedVal = value?.trim();
  if (trimmedVal) {
    parts.push(`--${optName} ${quoteToken(trimmedVal)}`);
  }
  return parts.join(' ') + ' ' + task;
}
