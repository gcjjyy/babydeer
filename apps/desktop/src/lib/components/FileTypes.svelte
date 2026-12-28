<!--
@component
Chooses the file types that open with Baby Deer, in groups, with the program that opens
each of them now.
-->
<script lang="ts">
  import type { Association } from "$lib/api/types";
  import { t } from "$lib/i18n/index.svelte";
  import Checkbox from "./Checkbox.svelte";

  interface Props {
    associations: readonly Association[];
    /** Ids of those that are to be opened with Baby Deer. */
    chosen: readonly string[];
    onchange: (chosen: string[]) => void;
  }
  let { associations, chosen, onchange }: Props = $props();

  const groups = $derived(
    (["essential", "more", "disc"] as const)
      .map((id) => ({ id, types: associations.filter((type) => type.group === id) }))
      .filter(({ types }) => types.length > 0),
  );

  function toggle(types: readonly Association[], on: boolean) {
    const ids = types.map((type) => type.id);
    const others = chosen.filter((id) => !ids.includes(id));
    onchange(on ? [...others, ...ids] : others);
  }

  function describe({ extensions, ours, current }: Association): string {
    const program = ours ? t("settings.typesOurs") : current;
    const names = extensions.map((extension) => `.${extension}`).join(" ");
    return program ? `${names}, ${t("settings.typesNow", { program })}` : names;
  }
</script>

<div class="groups">
  {#each groups as { id, types } (id)}
    {const count = $derived(types.filter((type) => chosen.includes(type.id)).length)}
    <div role="group" aria-label={t(`settings.types_${id}`)}>
      <div class="heading">
        <Checkbox
          checked={count === types.length}
          mixed={count > 0 && count < types.length}
          onchange={(on) => toggle(types, on)}
        >
          {t(`settings.types_${id}`)}
        </Checkbox>
      </div>
      <ul>
        {#each types as type (type.id)}
          <li>
            <Checkbox
              checked={chosen.includes(type.id)}
              onchange={(on) => toggle([type], on)}
              hint={describe(type)}
            >
              {type.name}
            </Checkbox>
          </li>
        {/each}
      </ul>
    </div>
  {/each}
</div>

<style>
  .groups {
    display: grid;
    gap: 16px;
  }

  .heading {
    padding-bottom: 8px;
    border-bottom: 1px solid var(--seam);
    font-weight: 600;
  }

  ul {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(168px, 1fr));
    gap: 8px 16px;
    padding-top: 8px;
  }

  li {
    min-width: 0;
  }
</style>
