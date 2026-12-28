<!--
@component
A sheet of paper that shows the kind of a file by its colour and a small picture, or a
folder. The name or a column next to it says the same in words.
-->
<script lang="ts">
  import type { Kind } from "$lib/api/types";

  interface Props {
    kind: Kind | "folder";
    size?: number;
    "aria-label"?: string;
  }
  let { kind, size = 20, "aria-label": label }: Props = $props();

  const PICTURES: Record<Kind, string> = {
    document: "M7.5 11.5H14.5M7.5 14.5H12",
    image: "M6.5 16 9.5 12.5 11.5 14.5 13 13 15.5 16M13.5 10.500v.01",
    video: "M9.5 10.500V15.500L13.5 13Z",
    audio:
      "M9.5 15.500V10.500L13.5 9.500V14.500M9.5 15.500a1 1 0 1 1-2 0 1 1 0 0 1 2 0M13.5 14.500a1 1 0 1 1-2 0 1 1 0 0 1 2 0",
    code: "M9 11 7 13 9 15M13 11 15 13 13 15",
    archive: "M11 5V6.500M11 9V10.500M9.7 13H12.300V16H9.700Z",
    program: "M7 10.500H15V16H7ZM7 12.500H15",
    other: "M8 13v.01M11 13v.01M14 13v.01",
  };
</script>

<svg
  width={size}
  height={size}
  viewBox="0 0 22 22"
  style:--tint="var(--{kind === 'folder' ? 'forest' : kind})"
  role={label ? "img" : undefined}
  aria-label={label}
  aria-hidden={label ? undefined : true}
>
  {#if kind === "folder"}
    <path
      class="back"
      d="M2 6.500Q2 4 4.5 4H8L10.5 6.500H17.500Q20 6.5 20 9V15Q20 18 17 18H5Q2 18 2 15Z"
    />
    <path class="front" d="M2 9.500H20V15Q20 18 17 18H5Q2 18 2 15Z" />
  {:else}
    <path
      class="sheet"
      d="M7 2H13L18.5 7.500V17Q18.5 20 15.5 20H6.500Q3.5 20 3.5 17V5Q3.5 2 7 2Z"
    />
    <path class="corner" d="M13 2 18.5 7.500H15Q13 7.5 13 5.500Z" />
    <path class="picture" d={PICTURES[kind]} />
  {/if}
</svg>

<style>
  .back {
    fill: color-mix(in oklab, var(--tint) 58%, var(--paper));
  }

  .front {
    fill: color-mix(in oklab, var(--tint) 36%, var(--paper));
  }

  .sheet {
    fill: color-mix(in oklab, var(--tint) 24%, var(--paper));
  }

  .corner {
    fill: var(--tint);
  }

  .picture {
    fill: none;
    stroke: color-mix(in oklab, var(--tint) 78%, var(--ink));
    stroke-width: 1.5;
    stroke-linecap: round;
    stroke-linejoin: round;
  }

  @media (forced-colors: active) {
    svg {
      forced-color-adjust: none;
    }
  }
</style>
