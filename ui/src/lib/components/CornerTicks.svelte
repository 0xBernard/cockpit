<script lang="ts">
  let {
    inset = 10,
    size = 11
  }: {
    inset?: number;
    size?: number;
  } = $props();
</script>

<div class="pointer-events-none absolute inset-0 z-0 overflow-hidden" aria-hidden="true">
  <!-- Top-left crop tick -->
  <span
    class="absolute border-t border-l border-[var(--reg-tick)]"
    style="top: {inset}px; left: {inset}px; width: {size}px; height: {size}px;"
  ></span>
  <!-- Top-right crop tick -->
  <span
    class="absolute border-t border-r border-[var(--reg-tick)]"
    style="top: {inset}px; right: {inset}px; width: {size}px; height: {size}px;"
  ></span>
  <!-- Bottom-left crop tick -->
  <span
    class="absolute border-b border-l border-[var(--reg-tick)]"
    style="bottom: {inset}px; left: {inset}px; width: {size}px; height: {size}px;"
  ></span>
  <!-- Bottom-right crop tick -->
  <span
    class="absolute border-b border-r border-[var(--reg-tick)]"
    style="bottom: {inset}px; right: {inset}px; width: {size}px; height: {size}px;"
  ></span>
</div>
