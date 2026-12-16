export type Stage = 'worker' | 'verifier';

// Only the leading options belong to the command. Never modify the user's task.
export function swarmOptions(command: string) {
  const prefix = /^\s*\/swarm(?:\s+|$)/.exec(command)?.[0] ?? '';
  const entries: {stage: Stage; name: string; start: number; end: number}[] = [];
  let index = prefix.length;
  const option = /--(?:read-only|(?:worker|verifier)\s+(?:"(?:[^"\\]|\\.)*"|[^"\s]\S*))(?:\s+|$)/y;
  while (index < command.length) {
    option.lastIndex = index;
    const match = option.exec(command);
    if (!match) break;
    const token = match[0].trimEnd();
    if (token !== '--read-only') {
      const stage = token.startsWith('--worker') ? 'worker' : 'verifier';
      const raw = token.slice(stage.length + 2).trimStart();
      let name = raw;
      if (raw.startsWith('"')) {
        try { name = JSON.parse(raw); } catch { break; }
      }
      entries.push({stage, name, start:index, end:option.lastIndex});
    }
    index = option.lastIndex;
  }
  return {entries, prefix, task:command.slice(index)};
}

export function toggleRole(command: string, stage: Stage, name: string) {
  const {entries, prefix} = swarmOptions(command);
  const matches = entries.filter(e=>e.stage===stage && e.name===name);
  if (matches.length) {
    for (const entry of matches.reverse()) command = command.slice(0,entry.start) + command.slice(entry.end);
    return command;
  }
  const token = /^[a-zA-Z0-9_@-]+$/.test(name) ? name : JSON.stringify(name);
  return prefix.trimEnd() + ' --' + stage + ' ' + token + ' ' + command.slice(prefix.length);
}
