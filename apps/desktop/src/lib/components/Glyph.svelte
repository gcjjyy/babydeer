<!--
@component
Most controls have their own label. Only icons conveying additional information
such as a locked archive or a folder need to announce themselves.
-->
<script lang="ts">
  import { glyphs, type GlyphName } from "./glyphs";

  interface Props {
    name: GlyphName;
    size?: number;
    strokeWidth?: number;
    class?: string;
    "aria-label"?: string;
  }

  let { name, size = 16, strokeWidth = 1.7, class: classes, "aria-label": label }: Props = $props();
</script>

<svg
  class={classes}
  width={size}
  height={size}
  viewBox="0 0 20 20"
  fill="none"
  stroke="currentColor"
  stroke-width={strokeWidth}
  stroke-linecap="round"
  stroke-linejoin="round"
  role={label ? "img" : undefined}
  aria-label={label}
  aria-hidden={label ? undefined : true}
>
  <path d={glyphs[name]} />
</svg>
