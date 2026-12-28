<!--
@component
A spotted fawn waits outside a hanok sewn from patches. Each answer dyes another part of the house.
The door opens onto the path when the house is ready for visitors.
-->
<script lang="ts" module>
  export const HOUSE_PARTS = ["ground", "walls", "door", "windows", "roof", "chimney"] as const;
  export type HousePart = (typeof HOUSE_PARTS)[number];

  const roof = "M103 137Q180 149 257 137Q273 175 329 182Q297 200 180 200T31 182Q87 175 103 137Z";
</script>

<script lang="ts">
  interface Props {
    parts?: readonly HousePart[];
    lit?: boolean;
    closed?: boolean;
    label?: string;
  }
  let { parts = HOUSE_PARTS, lit = false, closed = false, label }: Props = $props();
  const id = $props.id();
</script>

<!-- Extend the landscape beyond the square so even a wide, shallow panel has a horizon. -->
<svg
  viewBox="-130 0 520 520"
  role={label ? "img" : undefined}
  aria-label={label}
  aria-hidden={label ? undefined : true}
  class={{ closed, lit }}
>
  <defs>
    <clipPath id="{id}-tiles"><path d={roof} /></clipPath>
    <pattern id="{id}-lattice" patternUnits="userSpaceOnUse" width="10" height="14">
      <path d="M0 0H10V14H0Z" fill="none" stroke="var(--wood)" stroke-width="1.6" />
    </pattern>
    <linearGradient id="{id}-glow" x1="0" y1="0" x2="0" y2="1">
      <stop stop-color="#fff7ad" stop-opacity=".96" />
      <stop offset="1" stop-color="var(--gardenia)" stop-opacity="0" />
    </linearGradient>
  </defs>

  <!-- The same disc is a persimmon sun by day and a harvest moon at night. -->
  <circle cx="203" cy="48" r="55" fill="var(--sun)" opacity=".15" />
  <circle cx="203" cy="48" r="44" fill="var(--sun)" />
  <g fill="var(--cloud)">
    <path d="M-128 63h49a14 14 0 0 1 20-11 24 24 0 0 1 45 6h13a8 8 0 0 1 8 8H-128Z" />
    <path d="M202 70h58a17 17 0 0 1 29-6 11 11 0 0 1 19 6h39v4H202Z" />
    <rect x="-36" y="72" width="63" height="3" rx="1.5" />
  </g>
  <path
    d="M60 53q6-1 9 5 2-7 9-8m5-12q4-1 7 3 2-5 7-6"
    fill="none"
    stroke="var(--birds)"
    stroke-width="2"
    stroke-linecap="round"
  />
  <path
    d="M-2000 130H-40Q-10 130 39 99T140 115T256 115Q318 70 353 105T443 125H2360V295H-2000Z"
    fill="var(--far)"
  />
  <path
    d="M-2000 161H-62C0 95 60 122 128 173S269 120 327 136S362 159 462 159H2360V292H-2000Z"
    fill="var(--near)"
  />
  <path
    d="M-2000 200H-65Q-30 150 18 183T138 208L271 199Q362 142 410 200H2360V300H-2000Z"
    fill="var(--hill)"
  />

  <g transform="translate(64 35) scale(.88)">
    {@render pine(-206, 280, 2.35)}
    {@render pine(332, 283, 0.74)}

    <g class={{ unfinished: !parts.includes("ground") }}>
      <path d="M-2000 276H2360V2360H-2000Z" fill="var(--grass)" />
      <path
        d="M-2000 308H-214Q-131 340 101 319C213 310 221 340 341 322T475 309H2360V2360H-2000Z"
        fill="var(--field)"
      />
      <path
        d="M158 302C163 340 256 350 178 379C68 416 61 461 144 527S380 836 198 2360H820C620 1614 707 858 396 531C359 492 281 476 262 444C238 402 351 396 277 351Q257 337 220 320Q204 311 202 302Z"
        fill="var(--path)"
      />
      <path d="M63 280H297V296H63Z" fill="var(--stone)" />
      <path d="M57 276H303V284H57ZM142 291H218V298H142ZM134 299H226V306H134Z" fill="var(--step)" />
      <path class="stitch" d="M65 290H141M219 290H295" />
    </g>

    <g class={{ unfinished: !parts.includes("chimney") }}>
      <path fill="var(--brick)" d="M265 122h21v54h-21z" />
      <path fill="var(--wood)" d="M261 116h29v9h-29z" />
      <path class="stitch" d="M268 129V158M283 129V158" />
      {#if parts.includes("chimney") && !closed}
        <path
          d="M276 105C292 92 244 94 261 82"
          fill="none"
          stroke="var(--cloud)"
          stroke-width="7"
          stroke-linecap="round"
        />
      {/if}
    </g>

    <g class={{ unfinished: !parts.includes("walls") }}>
      <path d="M70 191H290V278H70Z" fill="var(--wall)" />
      <!-- Jogakbo scraps under the windows and across the lintel. -->
      <path fill="var(--ochre)" d="M76 252H108V272H76ZM144 206H169V219H144Z" />
      <path fill="var(--jade)" d="M108 252H139V272H108ZM191 206H216V219H191Z" />
      <path fill="var(--brick)" d="M169 206H191V219H169ZM221 252H248V272H221Z" />
      <path fill="var(--apricot)" d="M248 252H284V272H248Z" />
      <path
        fill="var(--wood)"
        d="M67 196H293V208H67ZM67 272H293V279H67ZM70 208H77V272H70ZM137 208H145V272H137ZM215 208H223V272H215ZM283 208H290V272H283Z"
      />
      <path class="stitch" d="M81 265H133M227 265H279" />
    </g>

    <g class={{ unfinished: !parts.includes("windows") }}>
      {#each [87, 233] as x (x)}
        <g transform="translate({x} 216)">
          <rect width="40" height="34" fill="var(--window)" stroke="var(--wood)" stroke-width="4" />
          <rect width="40" height="30" y="2" fill="url(#{id}-lattice)" />
          <path d="M20 0V34" stroke="var(--wood)" stroke-width="3" />
          <path class="stitch" d="M-3 38H43" />
        </g>
      {/each}
    </g>

    <g class={{ unfinished: !parts.includes("door") }}>
      <rect
        x="151"
        y="221"
        width="58"
        height="56"
        fill="var(--door)"
        stroke="var(--wood)"
        stroke-width="4"
      />
      {#if lit}
        <path class="light" d="M153 275H207L253 359H107Z" fill="url(#{id}-glow)" />
      {:else}
        <path d="M180 222V276" stroke="var(--wood)" stroke-width="3" />
        {#each [155, 185] as x (x)}
          <rect {x} y="226" width="20" height="24" fill="var(--window)" />
          <rect {x} y="226" width="20" height="24" fill="url(#{id}-lattice)" />
        {/each}
        <path
          d="M174 259h-1m14 0h-1"
          stroke="var(--gardenia)"
          stroke-width="4"
          stroke-linecap="round"
        />
      {/if}
      <path class="stitch" d="M155 272H205" />
    </g>

    <g class={{ unfinished: !parts.includes("roof") }}>
      <path d={roof} fill="var(--tile)" />
      <g clip-path="url(#{id}-tiles)" fill="var(--tile-shade)">
        <path
          d="M30 137H144V167H30ZM193 137H243V167H193ZM98 167H193V202H98ZM243 167H340V202H243Z"
        />
        {#each Array(19) as _, i (i)}
          {const offset = i - 9}
          <path
            d="M{180 + offset * 8} 137q{offset * 1.4} 33 {offset * 7} 66"
            fill="none"
            stroke="var(--tile-line)"
            stroke-width="2"
          />
        {/each}
      </g>
      <path
        d="M96 132Q180 147 264 132M31 182Q63 200 180 200T329 182"
        fill="none"
        stroke="var(--ridge)"
        stroke-width="9"
        stroke-linecap="round"
      />
      <path class="stitch" d="M101 133Q180 147 259 133M35 184Q63 200 180 200T325 184" />
    </g>

    <g stroke="var(--pine)" stroke-width="2" stroke-linecap="round" fill="none" opacity=".65">
      <path
        d="M114 340l-4-4m7 4 2-6M325 389l3-4m-7 4-2-5M355 340l-2-5m6 5 4-4M74 416l-3-7m10 7 5-6"
      />
    </g>
    {@render shrub(46, 302, 1)}
    {@render shrub(315, 309, -1)}
  </g>

  {@render clump(109, 462, 0.96)}
  {@render clump(353, 429, -0.85)}
  {@render clump(-71, 563, 0.89)}
  {@render clump(148, 596, -0.76)}

  <!-- Spotted fawn standing in the garden. -->
  <g transform="translate(-104 148)">
    <ellipse cx="104" cy="348" rx="110" ry="13" fill="var(--hoof-shadow)" />
    <!-- Far legs, tail and the darker flank behind the breast. -->
    <path
      fill="var(--chestnut)"
      d="M55 258Q53 282 65 300L80 337H94L81 302Q82 278 101 268ZM150 260L157 336H171Q171 293 178 249Z"
    />
    <path fill="var(--hoof)" d="M80 333H93Q99 340 95 340H82ZM156 333H171Q176 340 173 340H157Z" />
    <path fill="var(--chestnut)" d="M46 240Q-8 246-10 201Q11 204 25 210Q38 217 46 240Z" />
    <path fill="var(--cream)" d="M35 236Q-5 236-10 201Q0 220 18 221Z" />
    <path
      fill="var(--coat)"
      d="M123 156Q121 202 88 203Q16 191 13 251Q13 273 28 291L18 342H33L51 300Q54 288 63 280Q95 293 130 281L139 350H155L160 287Q201 270 195 222L181 155Z"
    />
    <path
      fill="var(--chestnut)"
      d="M13 251Q14 278 28 291L18 342H26L36 287Q15 265 13 251ZM63 280Q96 282 109 258L130 281Q99 298 63 280Z"
    />
    <path
      fill="var(--cream)"
      d="M136 183Q146 196 132 216L140 213Q123 243 125 257L133 249Q139 275 160 287Q198 274 196 228L203 234Q200 208 181 182Z"
    />
    <path fill="var(--hoof)" d="M18 339H33Q41 348 36 348H16ZM138 344H155Q164 354 156 354H139Z" />
    <g fill="var(--cream)">
      <ellipse cx="36" cy="235" rx="6" ry="5" />
      <ellipse cx="51" cy="218" rx="6" ry="4" />
      <ellipse cx="70" cy="232" rx="7" ry="6" />
      <ellipse cx="87" cy="217" rx="5" ry="4" />
      <circle cx="51" cy="253" r="5" />
      <ellipse cx="100" cy="242" rx="6" ry="5" />
      <circle cx="80" cy="259" r="4" />
    </g>

    <!-- Indigo collar and an open loop for the golden zipper pull. -->
    <path fill="var(--indigo-band)" d="M117 176Q149 192 187 177L190 196Q153 212 110 194Z" />
    <path
      fill="#f2b84b"
      fill-rule="evenodd"
      d="M153 198H163L168 221Q167 226 158 226T148 221ZM155 211L154 220H162L161 211Z"
    />
    <path fill="none" stroke="#8a522d" stroke-linecap="round" stroke-width="4" d="M158 194V202" />

    <!-- The fawn turns towards the visitor, with one ear pricked. -->
    <g transform="translate(2 12) scale(.935) rotate(-4 148 116)">
      <path
        fill="var(--ear)"
        d="M105 71Q78 17 11 17Q13 83 79 96ZM185 62Q208 7 259 7Q262 68 213 85Z"
      />
      <path
        fill="var(--coat)"
        d="M105 71Q78 17 11 17Q45 39 28 66Q47 91 79 96ZM185 62Q198 26 236 11Q231 44 257 31Q245 77 213 85Z"
      />
      <path
        fill="var(--inner-ear)"
        d="M85 73Q63 36 29 36Q38 76 82 84ZM202 65Q211 33 243 24Q235 60 210 74Z"
      />
      <path
        fill="var(--coat)"
        d="M64 98Q70 58 118 41L111 31Q130 31 139 37L136 23Q146 25 155 36Q176 31 181 35L176 40Q213 47 225 94Q226 108 232 121L226 120Q228 163 172 181Q115 193 68 150L72 159Q59 151 56 127L51 130Q50 112 64 98Z"
      />
      <path
        fill="var(--cream)"
        d="M61 132Q77 147 111 137Q130 131 139 115Q150 97 161 105Q168 109 174 121Q184 139 205 132Q221 127 226 119Q234 167 173 184Q106 200 61 132Z"
      />
      <g fill="var(--cream)">
        <ellipse cx="151" cy="57" rx="5" ry="8" />
        <ellipse cx="133" cy="72" rx="5" ry="7" transform="rotate(-28 133 72)" />
        <ellipse cx="171" cy="71" rx="5" ry="7" transform="rotate(22 171 71)" />
      </g>

      <path
        fill="none"
        stroke="var(--cream)"
        stroke-linecap="round"
        stroke-width="6"
        d="M86 93Q98 82 113 89M186 87Q196 81 205 89"
      />
      <g fill="var(--eyes)">
        <ellipse cx="106" cy="114" rx="15" ry="18" />
        <ellipse cx="197" cy="111" rx="12" ry="17" />
        <path d="M142 137Q143 127 160 128T177 137Q175 149 160 151Q148 150 142 137Z" />
      </g>
      <g fill="#fff">
        <circle cx="101" cy="107" r="5" />
        <circle cx="192" cy="105" r="4" />
        <circle cx="111" cy="122" r="2" />
        <circle cx="201" cy="119" r="2" />
      </g>
      <path fill="#fff" opacity=".45" d="M150 136Q154 131 163 133Q158 137 150 136Z" />
      <path
        fill="none"
        stroke="var(--eyes)"
        stroke-linecap="round"
        stroke-width="3.2"
        d="M160 149V157M148 158Q153 163 160 157Q167 163 173 157"
      />
      <g fill="var(--inner-ear)" opacity=".75">
        <ellipse cx="91" cy="144" rx="12" ry="6" />
        <ellipse cx="204" cy="138" rx="9" ry="5" />
      </g>
    </g>
  </g>
</svg>

{#snippet clump(x: number, y: number, scale: number)}
  <g transform="translate({x} {y}) scale({scale} {Math.abs(scale)})">
    <path d="M0 0Q-15-1-19-15Q-6-15 0 0M1 0Q4-14 18-12Q14 0 1 0" fill="var(--leaf)" />
    <path d="M0 0L-2-25M20 1L27-13" fill="none" stroke="var(--pine)" stroke-width="2.5" />
    <circle cx="-2" cy="-25" r="5" fill="var(--gardenia)" />
    <circle cx="27" cy="-13" r="3.5" fill="var(--cream)" />
  </g>
{/snippet}

{#snippet pine(x: number, y: number, scale: number)}
  <g transform="translate({x} {y}) scale({scale})">
    <path d="M-3 0 1-41 -5-88 7-53 5 0Z" fill="var(--wood)" />
    <path d="M-40-51Q-39-69-21-69Q-3-95 16-68Q35-68 38-51Z" fill="var(--pine)" />
    <path d="M-31-77Q-26-91-17-91Q0-117 15-92Q27-92 30-77Z" fill="var(--leaf)" />
  </g>
{/snippet}

{#snippet shrub(x: number, y: number, scale: number)}
  <g transform="translate({x} {y}) scale({scale} 1)">
    <path d="M-66 0V-32Q-48-39-39-27A25 25 0 0 1 8-21Q35-28 43 0Z" fill="var(--pine)" />
    <path d="M-48 0A18 18 0 0 1-15-10A22 22 0 0 1 27 0Z" fill="var(--leaf)" />
    <g fill="var(--gardenia)">
      <circle cx="4" cy="-13" r="3" /><circle cx="13" cy="-8" r="2" /><circle
        cx="-6"
        cy="-6"
        r="2"
      />
    </g>
  </g>
{/snippet}

<style>
  svg {
    width: 100%;
    height: 100%;
    overflow: visible;
    background: linear-gradient(var(--sky), light-dark(#fff2d5, #485079) 66%);
    --hoof-shadow: light-dark(#669176, #112c3a);
    --coat: light-dark(#d47b39, #bc6837);
    --chestnut: light-dark(#ab542c, #803e2e);
    --ear: light-dark(#77402a, #653332);
    --hoof: light-dark(#4c3440, #241e31);
    --cream: light-dark(#fff4d9, #ffe1ba);
    --eyes: #1d2433;
    --inner-ear: light-dark(#ffad8a, #ed947b);
    --indigo-band: #25436f;
    --sun: light-dark(#fc885a, #ffe7ad);
    --cloud: light-dark(#fffcf5, #6e799e);
    --birds: light-dark(#50617a, #d5d7de);
    --far: light-dark(#c0d5d2, #494f72);
    --near: light-dark(#92b8b6, #343f64);
    --hill: light-dark(#739d95, #253450);
    --pine: light-dark(#246360, #112839);
    --leaf: light-dark(#448777, #225054);
    --grass: light-dark(#abbf90, #2a4954);
    --field: light-dark(#84ad89, #183745);
    --path: light-dark(#f6deac, #526681);
    --step: light-dark(#fff0d8, #8591a4);
    --stone: light-dark(#bda993, #576881);
    --wood: light-dark(#744535, #402a30);
    --wall: light-dark(#ffefcf, #c5a78b);
    --brick: light-dark(#d46648, #a44837);
    --apricot: light-dark(#f5b577, #c78359);
    --jade: light-dark(#61a899, #34736e);
    --ochre: light-dark(#efb452, #bc773f);
    --window: light-dark(#ffd578, #ffcb63);
    --door: light-dark(#307573, #195254);
    --tile: light-dark(#305889, #284576);
    --tile-shade: light-dark(#24436d, #1e3459);
    --tile-line: light-dark(#5678a0, #435e8e);
    --ridge: light-dark(#172e50, #101d36);
  }

  .closed {
    --window: var(--ridge);
  }
  .lit {
    --door: #fff1aa;
  }

  /* A filter on an SVG group does not tint its children in every web view. */
  .unfinished {
    --grass: light-dark(#c2c7ae, #374655);
    --field: light-dark(#a5b8a2, #2a3949);
    --path: light-dark(#f8ebcf, #545e75);
    --wood: light-dark(#6a5750, #333345);
    --brick: light-dark(#b77a67, #834b4e);
    --apricot: light-dark(#e3c2a4, #987969);
    --ochre: light-dark(#d7b78f, #927258);
    --jade: light-dark(#99b4ab, #495f65);
    --window: light-dark(#f4e6cb, #998b7b);
    --door: light-dark(#537070, #364959);
    --tile: light-dark(#465f7a, #3b4d6a);
    --tile-shade: light-dark(#394e68, #313e59);
    --tile-line: light-dark(#7990a3, #586580);
    --ridge: light-dark(#23374f, #212b45);
  }

  path,
  rect {
    transition:
      fill var(--slow),
      stroke var(--slow);
  }

  .stitch {
    fill: none;
    stroke: var(--step);
    stroke-width: 1.5;
    stroke-dasharray: 4 3;
    opacity: 0;
    transition: opacity var(--slow);
  }

  .unfinished .stitch {
    opacity: 0.9;
  }
</style>
