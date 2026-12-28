<script lang="ts">
  import Button from "$lib/components/Button.svelte";
  import Checkbox from "$lib/components/Checkbox.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { hintOf } from "../pages";
  import Group from "../Group.svelte";
  import Setting from "../Setting.svelte";
  import { getSettings } from "../state.svelte";

  const model = getSettings();
  const { passwords } = model;
</script>

<Group>
  <Setting id="useSaved" layout="own">
    <Checkbox
      look="setting"
      checked={model.settings.useSavedPasswords}
      onchange={(useSavedPasswords) => model.change({ useSavedPasswords })}
      hint={hintOf("useSaved") ?? undefined}
    >
      {t("settings.useSaved")}
    </Checkbox>
  </Setting>
</Group>
<Group>
  <Setting id="saved" layout="below">
    {#if passwords.list.length > 0}
      <ul>
        {#each passwords.list as entry (entry.id)}
          <li>
            <span class="name">{entry.name}</span>
            <Button look="quiet" onclick={() => (passwords.asking = { kind: "rename", entry })}>
              {t("settings.passwordRename")}
            </Button>
            <Button look="quiet" onclick={() => (passwords.asking = { kind: "remove", entry })}>
              {t("settings.passwordRemove")}
            </Button>
          </li>
        {/each}
      </ul>
    {:else}
      <p>{t("settings.savedNone")}</p>
    {/if}
    <div class="add">
      <Button onclick={() => (passwords.asking = { kind: "add" })}>
        {t("settings.passwordAdd")}
      </Button>
    </div>
  </Setting>
</Group>

<style>
  p {
    color: var(--ink-soft);
  }

  li {
    display: flex;
    align-items: center;
    min-height: 36px;
  }

  li:not(:last-child) {
    border-bottom: 1px solid var(--seam);
  }

  .name {
    flex: 1;
    min-width: 0;
    font-weight: 500;
    overflow-wrap: anywhere;
  }

  li :global(.button:last-child) {
    margin-inline-end: -12px;
  }

  .add {
    margin-top: 12px;
  }
</style>
