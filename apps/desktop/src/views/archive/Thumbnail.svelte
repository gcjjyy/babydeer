<!--
@component
A file of the picture grid: what is in it, or a patch of its kind if that cannot be shown.
-->
<script lang="ts">
  import Glyph from "$lib/components/Glyph.svelte";
  import type { Row } from "$lib/api/types";
  import { getApp } from "$lib/app.svelte";
  import Patch from "$lib/components/Patch.svelte";
  import { preferences } from "$lib/preferences.svelte";
  import { isPicture, resolution } from "./pictures";
  import type { ArchiveState } from "./state.svelte";

  interface Props {
    archive: ArchiveState;
    row: Row;
  }
  let { archive, row }: Props = $props();

  const { backend, startup } = getApp();

  /** Milliseconds a picture has to stay in sight before it is unpacked. */
  const PAUSE = 80;

  /** Files that could not be shown although their name says so. */
  let failed: string | null = $state(null);
  let loaded: string | null = $state(null);

  const source = $derived.by(() => {
    if (!archive.unlocked || !isPicture(row, startup.platform)) return null;
    const side = resolution(preferences.pictures, window.devicePixelRatio);
    return backend.thumbnail(archive.archive!.id, row.path, side);
  });

  /** Pictures that only fly by are not worth the work. */
  function load(source: string) {
    return (image: HTMLImageElement) => {
      const pause = setTimeout(() => (image.src = source), PAUSE);
      return () => clearTimeout(pause);
    };
  }
</script>

{#if source && source !== failed}
  <!-- The name is below it. -->
  <img
    alt=""
    class={{ loaded: loaded !== null }}
    draggable="false"
    decoding="async"
    onload={() => (loaded = source)}
    onerror={() => (failed = source)}
    {@attach load(source)}
  />
{:else}
  <span class="cloth" style:--tint="var(--{row.folder ? 'ink-soft' : row.kind})">
    {#if row.folder}<Glyph name="folder" size={32} strokeWidth={1.25} />{:else}<Patch
        kind={row.kind}
        size={24}
      />{/if}
  </span>
{/if}

<style>
  /* As large as a photo, so that there are no holes between the pictures. */
  .cloth {
    display: grid;
    width: min(100%, var(--size) * 4 / 3);
    max-height: 100%;
    aspect-ratio: 4 / 3;
    place-items: center;
    background: color-mix(in srgb, var(--tint) 14%, transparent);
    color: var(--ink-soft);
  }

  img {
    max-width: 100%;
    max-height: var(--size);
    opacity: 0;
  }

  img.loaded {
    opacity: 1;
    transition: opacity var(--quick);
  }
</style>
