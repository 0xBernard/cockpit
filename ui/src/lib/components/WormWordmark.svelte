<script lang="ts">
  let {
    width = 136,
    class: className = '',
    label = 'Cockpit'
  }: {
    width?: number;
    class?: string;
    label?: string;
  } = $props();

  // Aspect ratio 170 : 32 (exact Danne & Blackburn ~19.4% stroke weight on 32u cap height)
  let height = $derived(Math.round((width * 32) / 170 * 10) / 10);
</script>

<svg
  xmlns="http://www.w3.org/2000/svg"
  {width}
  {height}
  viewBox="0 0 170 32"
  fill="none"
  role="img"
  aria-label={label}
  class="block shrink-0 overflow-hidden {className}"
>
  <g
    stroke="currentColor"
    stroke-width="6.2"
    stroke-linecap="butt"
    stroke-linejoin="round"
  >
    <!-- C -->
    <path d="M 22.5 3.1 H 10.6 A 7.5 7.5 0 0 0 3.1 10.6 V 21.4 A 7.5 7.5 0 0 0 10.6 28.9 H 22.5" />
    <!-- O -->
    <path d="M 36.6 3.1 H 40.6 A 7.5 7.5 0 0 1 48.1 10.6 V 21.4 A 7.5 7.5 0 0 1 40.6 28.9 H 36.6 A 7.5 7.5 0 0 1 29.1 21.4 V 10.6 A 7.5 7.5 0 0 1 36.6 3.1 Z" />
    <!-- C -->
    <path d="M 77.2 3.1 H 65.3 A 7.5 7.5 0 0 0 57.8 10.6 V 21.4 A 7.5 7.5 0 0 0 65.3 28.9 H 77.2" />
    <!-- K -->
    <path d="M 84.2 0 V 32" />
    <path d="M 104.5 -2 L 89.2 13.5 Q 86.6 16 89.2 18.5 L 105 34" />
    <!-- P -->
    <path d="M 112.8 32 V 8.6 A 5.5 5.5 0 0 1 118.3 3.1 H 123.5 A 6.95 6.95 0 0 1 123.5 17 H 112.8" />
    <!-- I -->
    <path d="M 139.5 0 V 32" />
    <!-- T -->
    <path d="M 146.5 3.1 H 169.5 M 158 3.1 V 32" />
  </g>
</svg>
