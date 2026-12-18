<script lang="ts">
  import type { BoardRole } from '$lib/transport/client';
  import { setSwarmFlag, swarmOptions, toggleRole } from '$lib/utils/swarmRoles';
  let {roles, command=$bindable(), driver}: {roles:BoardRole[]; command:string; driver:string} = $props();
  const options=$derived(swarmOptions(command));
  const stages=['coordinator','worker','verifier'] as const;
  const choices=$derived([...roles,{name:'@driver',model:driver,provider:'',instructions:'Use the current model'}]);
</script>
{#if roles.length}
  <div class="mt-2 grid max-h-48 grid-cols-[minmax(0,1fr)_auto_auto_auto] items-center gap-x-3 gap-y-1 overflow-y-auto text-xs">
    <span>Role · model</span>
    {#each stages as stage}
      <span class="text-center capitalize">{stage}</span>
    {/each}
    {#each choices as role (role.name)}
      <span class="truncate" title={[role.provider,role.model,role.workspace_access,role.permission_profile,role.instructions].filter(Boolean).join(' · ')}>
        {role.name} · {role.model}
        {#if 'workspace_access' in role && role.workspace_access && role.workspace_access !== 'none'}
          <span class="mc-mono ml-1 text-[10px] text-[var(--accent-blue)]">[{role.workspace_access}]</span>
        {/if}
      </span>
      {#each stages as stage}
        <input type="checkbox" class="justify-self-center accent-[var(--accent-blue)]" aria-label={role.name+' '+stage}
          checked={options.entries.some(e=>e.stage===stage && e.name===role.name)}
          onchange={()=>command=toggleRole(command,stage,role.name)}/>
      {/each}
    {/each}
  </div>
  <div class="mt-2 flex flex-wrap items-center gap-4 text-xs">
    <label class="inline-flex items-center gap-1.5">
      <input
        type="checkbox"
        class="accent-[var(--accent-blue)]"
        checked={options.flags.independentReview}
        onchange={(e) => (command = setSwarmFlag(command, 'independent-review', e.currentTarget.checked))}
      />
      <span>Independent review (withhold implementer summary)</span>
    </label>
    <label class="inline-flex items-center gap-1.5">
      <input
        type="checkbox"
        class="accent-[var(--accent-blue)]"
        checked={options.flags.readOnly}
        onchange={(e) => (command = setSwarmFlag(command, 'read-only', e.currentTarget.checked))}
      />
      <span>Read-only swarm</span>
    </label>
  </div>
  <p class="mt-1 text-xs text-[var(--text-secondary)]">Each column uses only the roles you check. Leave a column empty for automatic selection.</p>
{:else}
  <p class="text-xs">Workers and verifiers use {driver}. Assign Board roles to use other models.</p>
{/if}
