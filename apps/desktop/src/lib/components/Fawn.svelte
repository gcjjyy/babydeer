<!--
@component
The fawn. Lying in the meadow, looking over an edge, or only its face, which walks along
with a job. Its mood follows what is going on; a text next to it always says the same.
-->
<script lang="ts" module>
  export type Mood = "calm" | "curious" | "sleepy" | "happy" | "sad";
</script>

<script lang="ts">
  interface Props {
    pose?: "lying" | "peeking" | "face";
    mood?: Mood;
  }
  let { pose = "lying", mood = "calm" }: Props = $props();

  const curious = $derived(mood === "curious");
  /** Degrees the ears hang down, or stand up. */
  const ears = $derived({ calm: 0, curious: 14, sleepy: -18, happy: 0, sad: -34 }[mood]);
  const BOX = { lying: "0 0 330 224", peeking: "0 0 120 80", face: "0 6 120 87" };
</script>

<svg class="fawn" viewBox={BOX[pose]} aria-hidden="true" data-mood={mood}>
  {#if pose === "lying"}
    <path fill="var(--coat-dark)" d="M286 146C298 122 316 122 322 130C326 146 312 164 292 168Z" />
    <path fill="var(--cream)" d="M294 152C304 138 314 136 319 136C318 148 308 160 296 163Z" />
    <path fill="var(--coat)" d="M84 224C78 150 128 108 192 108C262 108 304 150 304 224Z" />
    <path
      fill="var(--coat-dark)"
      opacity="0.55"
      d="M214 224C208 184 232 164 260 166C290 168 306 190 304 224Z"
    />
    <g fill="var(--cream)">
      <ellipse cx="190" cy="128" rx="8" ry="6" />
      <ellipse cx="219" cy="136" rx="7" ry="6" />
      <ellipse cx="247" cy="150" rx="7" ry="5.5" />
      <ellipse cx="204" cy="155" rx="6.5" ry="5.5" />
      <ellipse cx="232" cy="170" rx="6" ry="5" />
      <ellipse cx="193" cy="181" rx="6" ry="5" />
      <ellipse cx="270" cy="173" rx="5.5" ry="5" />
    </g>
    <path
      fill="var(--coat-dark)"
      d="M208 224V220A14 14 0 0 1 222 206H264A14 14 0 0 1 278 220V224Z"
    />
    <path fill="var(--cream)" d="M70 224C68 186 86 170 112 170S156 186 154 224Z" />
    <path
      fill="var(--coat)"
      d="M40 224V221A15 15 0 0 1 55 206H97A15 15 0 0 1 112 221V224ZM116 224V221A15 15 0 0 1 131 206H173A15 15 0 0 1 188 221V224Z"
    />
    <path
      fill="var(--nose)"
      d="M40 224V221A15 15 0 0 1 54 206V224ZM116 224V221A15 15 0 0 1 130 206V224ZM208 224V220A14 14 0 0 1 220 206.200V224Z"
    />
    <g transform="translate(9 {curious ? 6 : 14}) scale(1.75)">{@render head()}</g>
  {:else if pose === "peeking"}
    <g transform="translate(0 {mood === 'sleepy' ? -5 : -9})">{@render head()}</g>
    {#each [22, 98] as x (x)}
      <path fill="var(--coat)" d="M{x - 8} 80V73A8 8 0 0 1 {x + 8} 73V80Z" />
      <path fill="var(--nose)" d="M{x - 8} 80V77H{x + 8}V80Z" />
    {/each}
  {:else}
    {@render head()}
  {/if}
</svg>

{#snippet ear()}
  <g class="ear" style:transform="rotate({ears}deg)">
    <path fill="var(--coat-dark)" d="M37 42C24 47 4 40 1 25C0 18 6 16 13 17C27 19 38 29 41 38Z" />
    <path fill="var(--blush)" d="M33 38C23 40 11 35 8 26C7 22 11 22 15 23C24 25 31 31 33 38Z" />
  </g>
{/snippet}

{#snippet head()}
  {@render ear()}
  <g transform="translate(120) scale(-1 1)">{@render ear()}</g>
  <path
    fill="var(--coat)"
    d="M60 17C82 17 97 33 97 55C97 78 80 91 60 91C40 91 23 78 23 55C23 33 38 17 60 17Z"
  />
  <path fill="var(--coat)" d="M52 20Q52 10 61 8Q59 13 63 14Q66 11 70 12Q70 18 64 21Z" />
  <g fill="var(--cream)">
    <ellipse cx="60" cy="29" rx="2.8" ry="3.8" />
    <ellipse cx="49" cy="33" rx="2.6" ry="3.4" transform="rotate(-24 49 33)" />
    <ellipse cx="71" cy="33" rx="2.6" ry="3.4" transform="rotate(24 71 33)" />
    <ellipse cx="60" cy="74" rx="17" ry="13" />
  </g>
  <g fill="var(--blush)" opacity="0.85">
    <ellipse cx="33.5" cy="68" rx="6" ry="3.8" />
    <ellipse cx="86.5" cy="68" rx="6" ry="3.8" />
  </g>
  {#each [41, 79] as x (x)}
    {#if mood === "sleepy"}
      <path class="line" d="M{x - 6} 57Q{x} 62 {x + 6} 57" />
    {:else if mood === "happy"}
      <path class="line" d="M{x - 6} 59Q{x} 51 {x + 6} 59" />
    {:else}
      <ellipse
        cx={x}
        cy="57"
        rx={curious ? 6.4 : 5.6}
        ry={curious ? 7.8 : 6.8}
        fill="var(--nose)"
      />
      <circle cx={x + 1.8} cy="54" r="2.1" fill="#fff" />
      <circle cx={x - 1.8} cy="60" r="1" fill="#fff" />
    {/if}
  {/each}
  <path fill="var(--nose)" d="M53.5 67Q53.5 63.5 60 63.500T66.5 67Q66 71 60 72Q54 71 53.5 67Z" />
  {#if curious}
    <ellipse cx="60" cy="78" rx="2.6" ry="3" fill="var(--nose)" />
  {:else if mood === "sad"}
    <path class="line thin" d="M56 79Q60 75 64 79" />
  {:else}
    <path class="line thin" d="M54.5 75.500Q57.2 79.1 60 75.500Q62.8 79.1 65.5 75.5" />
  {/if}
{/snippet}

<style>
  /* Ears may reach out of the picture. */
  svg {
    width: 100%;
    overflow: visible;
  }

  .ear {
    transform-origin: 38px 38px;
    transition: transform var(--slow);
  }

  .line {
    fill: none;
    stroke: var(--nose);
    stroke-width: 2.8;
    stroke-linecap: round;
  }

  .thin {
    stroke-width: 2;
  }
</style>
