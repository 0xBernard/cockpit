<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
</script>

{#if cockpit.canManageChatGpt}
  <button type="button" class="font-medium text-[var(--accent-blue)] hover:underline"
    title="Open ChatGPT settings to review plan and app limits"
    onclick={() => cockpit.chatGptAccount('usage').catch(e => cockpit.pushToast(String(e), 'error'))}>
    Manage usage ↗
  </button>
{:else}
  <span>chatgpt.com/settings/usage</span>
{/if}
