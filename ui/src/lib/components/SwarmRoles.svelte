<script lang="ts">
  import type { BoardRole } from '$lib/transport/client';
  import { swarmOptions, toggleRole } from '$lib/utils/swarmRoles';
  let {roles, command=$bindable(), driver}: {roles:BoardRole[]; command:string; driver:string} = $props();
  const options=$derived(swarmOptions(command));
  const stages=['worker','verifier'] as const;
  const choices=$derived([...roles,{name:'@driver',model:driver,provider:'',instructions:'Use the current model'}]);
</script>
{#if roles.length}
  <div class="mt-2 grid max-h-44 grid-cols-[minmax(0,1fr)_auto_auto] items-center gap-x-3 gap-y-1 overflow-y-auto text-xs">
    <span>Role · model</span>
    {#each stages as stage}
      <span class="text-center capitalize">{stage}</span>
    {/each}
    {#each choices as role (role.name)}
      <span class="truncate" title={[role.provider,role.model,role.instructions].filter(Boolean).join(' · ')}>{role.name} · {role.model}</span>
      {#each stages as stage}
        <input type="checkbox" class="justify-self-center accent-[var(--accent-blue)]" aria-label={role.name+' '+stage}
          checked={options.entries.some(e=>e.stage===stage && e.name===role.name)}
          onchange={()=>command=toggleRole(command,stage,role.name)}/>
      {/each}
    {/each}
  </div>
  <p class="mt-1 text-xs text-[var(--text-secondary)]">Each column uses only the roles you check. Leave a column empty for automatic selection.</p>
{:else}
  <p class="text-xs">Workers and verifiers use {driver}. Assign Board roles to use other models.</p>
{/if}
