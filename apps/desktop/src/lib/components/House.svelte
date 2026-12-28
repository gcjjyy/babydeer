<!--
@component
A spotted fawn waits outside a hanok sewn from patches. Each answer dyes another part of the house.
The door opens onto the path when the house is ready for visitors.
-->
<script lang="ts" module>
  export const HOUSE_PARTS = ["ground", "walls", "door", "windows", "roof", "chimney"] as const;
  export type HousePart = (typeof HOUSE_PARTS)[number];
</script>

<script lang="ts">
  interface Props {
    parts?: readonly HousePart[];
    lit?: boolean;
    closed?: boolean;
    label?: string;
  }
  let { parts = HOUSE_PARTS, lit = false, closed = false, label }: Props = $props();
</script>

<!-- Extend the landscape beyond the square so even a wide, shallow panel has a horizon. -->
<svg
  viewBox="-130 0 520 520"
  role={label ? "img" : undefined}
  aria-label={label}
  aria-hidden={label ? undefined : true}
  class={{ closed, lit }}
>
  <!-- A low sun by day and a harvest moon at night. -->
  <circle cx="205" cy="61" r="46" fill="var(--sun)" />
  <g fill="var(--cloud)">
    <path d="M-101 71a19 19 0 0 1 27-15 32 32 0 0 1 60 3H8a12 12 0 0 1 12 12Z" />
    <path d="M180 79a6 6 0 0 1 6-6h47a21 21 0 0 1 39-6 14 14 0 0 1 20 12Z" />
  </g>
  <path
    d="M51 78q8-2 13 6 3-9 12-11M86 54q6-1 10 5 2-7 9-9"
    fill="none"
    stroke="var(--birds)"
    stroke-width="3"
    stroke-linecap="round"
  />
  <path
    d="M-2000 184H-115C-16 184 3 109 75 109S153 162 223 162S266 77 365 77S490 150 576 150H2360V300H-2000Z"
    fill="var(--far)"
  />
  <path
    d="M-2000 212H-420C-299 212-209 154-72 154C47 154 103 222 180 222S357 165 474 165H2360V300H-2000Z"
    fill="var(--near)"
  />

  <g transform="translate(98 20) scale(.82)">
    <g class={{ unfinished: !parts.includes("ground") }}>
      <path d="M-2000 276H2360V2360H-2000Z" fill="var(--grass)" />
      <path
        d="M-2000 345H-187Q-50 345 108 324T385 340Q467 357 600 357H2360V2360H-2000Z"
        fill="var(--field)"
      />
      <path
        d="M158 302C174 349 261 353 190 390C77 449 84 479 154 541S380 836 198 2360H820C620 1614 707 858 388 531C343 490 264 476 249 444C235 405 318 393 266 351Q257 337 220 320Q204 311 202 302Z"
        fill="var(--path)"
      />
      <path d="M63 280H297V296H63Z" fill="var(--stone)" />
      <path d="M57 276H303V284H57ZM142 291H218V298H142ZM134 299H226V306H134Z" fill="var(--step)" />
      <path class="stitch" d="M65 290H141M219 290H295" />
    </g>

    <g class={{ unfinished: !parts.includes("chimney") }}>
      <path fill="var(--brick)" d="M265 122h21v54h-21z" />
      <path fill="var(--ridge)" d="M261 116h29v9h-29z" />
      <path class="stitch" d="M275 130V158" />
      {#if parts.includes("chimney") && !closed}
        <path
          d="M276 105C293 87 248 97 263 79"
          fill="none"
          stroke="var(--cloud)"
          stroke-width="7"
          stroke-linecap="round"
        />
      {/if}
    </g>

    <g class={{ unfinished: !parts.includes("walls") }}>
      <path d="M70 191H290V278H70Z" fill="var(--wall)" />
      <!-- A small band of jogakbo beneath the windows. -->
      <path fill="var(--ochre)" d="M76 254H108V272H76ZM248 254H284V272H248Z" />
      <path fill="var(--brick)" d="M108 254H139V272H108ZM221 254H248V272H221Z" />
      <path
        fill="var(--wood)"
        d="M67 196H293V207H67ZM67 272H293V279H67ZM70 207H78V272H70ZM137 207H145V272H137ZM215 207H223V272H215ZM282 207H290V272H282Z"
      />
      <path class="stitch" d="M81 264H133M227 264H279" />
    </g>

    <g class={{ unfinished: !parts.includes("windows") }}>
      {#each [87, 233] as x (x)}
        <g transform="translate({x} 215)">
          <rect width="40" height="31" fill="var(--window)" stroke="var(--wood)" stroke-width="4" />
          <path d="M20 0V31M0 14H40" stroke="var(--wood)" stroke-width="4" />
          <path class="stitch" d="M0 31H40" />
        </g>
      {/each}
    </g>

    <g class={{ unfinished: !parts.includes("door") }}>
      <rect
        x="151"
        y="216"
        width="58"
        height="61"
        fill="var(--door)"
        stroke="var(--wood)"
        stroke-width="4"
      />
      {#if lit}
        <path class="light" d="M153 275H207L221 306H139Z" fill="var(--light)" />
      {:else}
        <path d="M180 218V276" stroke="var(--wood)" stroke-width="4" />
        <path d="M155 221H175V246H155ZM185 221H205V246H185Z" fill="var(--window)" />
        <path
          d="M172 257h-1m18 0h-1"
          stroke="var(--gardenia)"
          stroke-width="5"
          stroke-linecap="round"
        />
      {/if}
      <path class="stitch" d="M155 271H205" />
    </g>

    <g class={{ unfinished: !parts.includes("roof") }}>
      <path
        d="M103 137Q180 149 257 137Q273 175 329 182Q297 200 180 200T31 182Q87 175 103 137Z"
        fill="var(--tile)"
      />
      <path
        d="M96 134Q180 149 264 134M31 182Q63 200 180 200T329 182"
        fill="none"
        stroke="var(--ridge)"
        stroke-width="10"
        stroke-linecap="round"
      />
      <path class="stitch" d="M101 135Q180 149 259 135M35 184Q63 200 180 200T325 184" />
    </g>

    <path fill="var(--pine)" d="M291 305Q292 279 316 278a31 31 0 0 1 57 0Q403 278 410 305Z" />
    <path fill="var(--leaf)" d="M264 307a29 29 0 0 1 54-12Q339 293 341 307Z" />
  </g>

  {@render clump(110, 453, 1)}
  {@render clump(350, 397, -0.87)}
  {@render clump(-66, 568, 0.94)}
  <!-- Spotted fawn standing in the garden. -->
  <g transform="translate(-103 170) scale(.94)">
    <ellipse cx="104" cy="348" rx="110" ry="13" fill="var(--hoof-shadow)" />
    <!-- Far legs, tail and the darker flank behind the breast. -->
    <path
      fill="var(--chestnut)"
      d="M55 258Q53 282 65 300L80 337H94L81 302Q82 278 101 268ZM150 260L157 336H171Q171 293 178 249Z"
    />
    <path fill="var(--ink)" d="M80 333H93Q99 340 95 340H82ZM156 333H171Q176 340 173 340H157Z" />
    <path fill="var(--chestnut)" d="M46 240Q-8 246-10 201Q11 204 25 210Q38 217 46 240Z" />
    <path fill="var(--cream)" d="M35 236Q-5 236-10 201Q0 220 18 221Z" />
    <path
      fill="var(--coat)"
      d="M123 156Q121 202 88 203Q16 191 13 251Q13 273 28 291L18 342H33L51 300Q54 288 63 280Q95 293 130 281L139 350H155L160 287Q201 270 195 222L181 155Z"
    />
    <path
      fill="var(--cream)"
      d="M138 193Q141 203 132 220Q118 245 130 267Q143 284 160 287Q201 270 195 222L188 190Z"
    />
    <path fill="var(--ink)" d="M18 339H33Q41 348 36 348H16ZM138 344H155Q164 354 156 354H139Z" />
    <g fill="var(--cream)">
      <ellipse cx="36" cy="235" rx="6" ry="5" />
      <ellipse cx="51" cy="218" rx="6" ry="4" />
      <ellipse cx="70" cy="232" rx="7" ry="6" />
      <ellipse cx="87" cy="217" rx="5" ry="4" />
      <circle cx="51" cy="253" r="5" />
      <ellipse cx="89" cy="249" rx="6" ry="5" />
    </g>

    <!-- Teal collar and an open loop for the golden zipper pull. -->
    <path fill="var(--band)" d="M117 173Q149 188 186 172L191 196Q153 212 110 194Z" />
    <path
      fill="var(--gardenia)"
      fill-rule="evenodd"
      d="M153 198H163L168 221Q167 226 158 226T148 221ZM155 211L154 220H162L161 211Z"
    />
    <path
      fill="none"
      stroke="var(--chestnut)"
      stroke-linecap="round"
      stroke-width="4"
      d="M158 194V202"
    />

    <!-- The fawn turns towards the visitor, with one ear pricked. -->
    <g transform="translate(2 12) scale(.935) rotate(-3 148 116)">
      <path
        fill="var(--chestnut)"
        d="M105 71Q78 17 11 17Q13 83 79 96ZM185 62Q205 16 249 16Q249 68 213 85Z"
      />
      <path
        fill="var(--cream)"
        d="M92 71Q69 32 22 29Q31 78 81 87ZM195 63Q208 33 239 27Q235 64 209 76Z"
      />
      <path
        fill="var(--peach)"
        d="M86 72Q62 46 39 45Q44 72 84 85ZM202 66Q211 43 226 42Q231 61 210 74Z"
      />
      <path
        fill="var(--coat)"
        d="M55 120Q58 58 118 41L111 31Q130 31 139 37L136 23Q148 26 157 37Q221 39 229 113Q232 161 173 182Q91 198 55 120Z"
      />
      <path
        fill="var(--cream)"
        d="M55 120Q77 149 111 138Q132 132 139 116Q155 93 172 116Q186 139 205 134Q223 129 229 113Q232 161 173 182Q91 198 55 120Z"
      />
      <g fill="var(--cream)">
        <ellipse cx="151" cy="57" rx="6" ry="8" />
        <ellipse cx="132" cy="72" rx="6" ry="8" transform="rotate(-28 132 72)" />
        <ellipse cx="171" cy="71" rx="6" ry="8" transform="rotate(22 171 71)" />
      </g>

      <g fill="var(--ink)">
        <ellipse cx="106" cy="111" rx="10" ry="15" />
        <ellipse cx="197" cy="108" rx="9" ry="14" />
        <path d="M142 137Q143 127 160 128T177 137Q175 149 160 151Q148 150 142 137Z" />
      </g>
      <path
        fill="none"
        stroke="var(--ink)"
        stroke-linecap="round"
        stroke-width="3.5"
        d="M160 149V157M148 158Q153 163 160 157Q167 163 173 157"
      />
    </g>
  </g>
</svg>

{#snippet clump(x: number, y: number, scale: number)}
  <g transform="translate({x} {y}) scale({scale} {Math.abs(scale)})">
    <path d="M0 0Q-15-1-19-15Q-6-15 0 0M1 0Q10-9 23-6Q15 4 1 0" fill="var(--leaf)" />
    <path d="M0 0L-2-25M6 -2L19-16" fill="none" stroke="var(--pine)" stroke-width="2.5" />
    <circle cx="-2" cy="-25" r="5" fill="var(--gardenia)" />
    <circle cx="19" cy="-16" r="3.5" fill="var(--cream)" />
  </g>
{/snippet}

<style>
  svg {
    width: 100%;
    height: 100%;
    overflow: visible;
    background: light-dark(#fff1d4, #172c3b);
    --ink: light-dark(#203844, #0d1f27);
    --band: #286366;
    --coat: light-dark(#db7846, #cd693b);
    --chestnut: light-dark(#a34c34, #973e2a);
    --cream: light-dark(#fff1d4, #ffe1bc);
    --peach: light-dark(#f6a186, #e68a69);
    --hoof-shadow: light-dark(#68967d, #1d393d);
    --sun: light-dark(#ee8254, #ffdf96);
    --cloud: light-dark(#fffdf5, #547484);
    --birds: light-dark(#286366, #b8d6cc);
    --far: light-dark(#ccddc5, #416273);
    --near: light-dark(#8db6a6, #2e4f5e);
    --pine: light-dark(#286366, #122f3e);
    --leaf: light-dark(#519580, #31716a);
    --grass: light-dark(#c7d7a7, #35595b);
    --field: light-dark(#a7c59a, #224449);
    --path: light-dark(#f7dfa9, #526c78);
    --step: light-dark(#fff1d4, #8fa2a8);
    --stone: light-dark(#bc976f, #577181);
    --wood: light-dark(#804633, #442f2b);
    --wall: light-dark(#fff1d4, #c9ae94);
    --brick: light-dark(#db7846, #b95839);
    --ochre: light-dark(#efad57, #c2824f);
    --window: light-dark(#ffd174, #ffbe57);
    --door: light-dark(#286366, #27555a);
    --tile: light-dark(#32686c, #206264);
    --ridge: light-dark(#203844, #102331);
    --light: light-dark(#ffda72, #ffca64);
  }

  .closed {
    --window: var(--ridge);
  }
  .lit {
    --door: #fff1aa;
  }

  /* A filter on an SVG group does not tint its children in every web view. */
  .unfinished {
    --grass: light-dark(#ced3b3, #3f5054);
    --field: light-dark(#b0c2a4, #2d434c);
    --path: light-dark(#f7e7c6, #51616e);
    --wood: light-dark(#7e6256, #423c43);
    --brick: light-dark(#bf8f78, #80595b);
    --ochre: light-dark(#e2c391, #907866);
    --window: light-dark(#eee0c6, #b4a18b);
    --door: light-dark(#69807a, #425057);
    --tile: light-dark(#728884, #49616f);
    --ridge: light-dark(#425b5e, #253b4b);
  }

  path,
  rect {
    transition:
      fill var(--slow),
      stroke var(--slow);
  }

  .stitch {
    fill: none;
    stroke: var(--cream);
    stroke-width: 2;
    stroke-dasharray: 5 4;
    opacity: 0;
    transition: opacity var(--slow);
  }

  .unfinished .stitch {
    opacity: 0.9;
  }
</style>
