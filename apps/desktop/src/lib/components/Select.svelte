<!--
@component
Chooses one of many options from a list that opens on demand. If there are only
a few, `Choice` shows them all at once.
-->
<script lang="ts" generics="T extends string | number | null">
  import DropDown from "./DropDown.svelte";

  interface Option {
    value: T;
    label: string;
    note?: string;
  }
  interface Props {
    label: string;
    hideLabel?: boolean;
    options: readonly Option[];
    value: T;
    onchange?: (value: T) => void;
    disabled?: boolean;
  }
  let {
    label,
    hideLabel = false,
    options,
    value = $bindable(),
    onchange,
    disabled = false,
  }: Props = $props();

  const chosen = $derived(options.find((option) => option.value === value));

  const entries = () =>
    options.map((option) => ({
      ...option,
      checked: option.value === value,
      action: () => {
        value = option.value;
        onchange?.(option.value);
      },
    }));
</script>

<DropDown {label} {hideLabel} value={chosen?.label ?? ""} {entries} role="listbox" {disabled} />
