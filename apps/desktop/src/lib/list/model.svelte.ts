/**
 * What a list shows, in which order, and what is selected in it.
 *
 * Items keep their index as long as they are in the list; sorting only changes
 * the order of the positions. The selection is one flag per item, so that
 * selecting 200 000 files is as quick as selecting one.
 */
export class ListModel<T> {
  #items: readonly T[] = $state.raw([]);
  /** Index of the item at each position. */
  #order: Uint32Array = $state.raw(new Uint32Array());
  /** Position of each item, the inverse of `#order`. */
  #positions = new Uint32Array();

  #selected = new Uint8Array();
  /** Counts changes of `#selected`, which is too large to be observed itself. */
  #changes = $state(0);
  #count = $state(0);

  /** Index of the item the keyboard is at. */
  #active = $state(-1);
  /** Index of the item where a selected range began. */
  #anchor = -1;

  /**
   * Where the list was left: the position at its upper edge, with fractions. Survives
   * the element that shows it, and is the same for rows and for tiles.
   */
  top = 0;
  #arrival = $state.raw({});

  /**
   * Replaces the content. Nothing is selected afterwards. With `stay`, it is the
   * same content with a few changes, and nobody wants to look for their place.
   */
  show(
    items: readonly T[],
    order: Uint32Array = identity(items.length),
    { stay = false } = {},
  ): void {
    this.#items = items;
    this.#selected = new Uint8Array(items.length);
    this.#active = -1;
    this.#anchor = -1;
    this.#arrange(order);
    if (!stay) this.top = 0;
    this.#changed();
  }

  /** Shows the same items in another order; the selection stays. */
  reorder(order: Uint32Array): void {
    this.#arrange(order);
    this.top = 0;
  }

  /** Another object for every new content or order. */
  get arrival(): object {
    return this.#arrival;
  }

  #arrange(order: Uint32Array): void {
    this.#positions = new Uint32Array(order.length);
    order.forEach((index, position) => (this.#positions[index] = position));
    this.#order = order;
    this.#arrival = {};
  }

  get length(): number {
    return this.#order.length;
  }

  /** All items in the order they were given. */
  get items(): readonly T[] {
    return this.#items;
  }

  at(position: number): T | undefined {
    return this.#items[this.#order[position] ?? -1];
  }

  /** First position whose item fulfils the condition, or -1. */
  find(condition: (item: T) => boolean, start = 0): number {
    for (let i = 0; i < this.length; i++) {
      const position = (start + i) % this.length;
      if (condition(this.at(position)!)) return position;
    }
    return -1;
  }

  /** Position the keyboard is at, or -1. */
  get active(): number {
    return this.#active < 0 || this.length === 0 ? -1 : this.#positions[this.#active]!;
  }

  isSelected(position: number): boolean {
    void this.#changes;
    return this.#selected[this.#order[position] ?? -1] === 1;
  }

  /** Number of selected items. */
  get count(): number {
    return this.#count;
  }

  /** The selected items from top to bottom. */
  get selection(): T[] {
    void this.#changes;
    const selection: T[] = [];
    if (this.#count === 0) return selection;
    for (const index of this.#order) {
      if (this.#selected[index]) selection.push(this.#items[index]!);
    }
    return selection;
  }

  /** Moves the keyboard without changing the selection. */
  goTo(position: number): void {
    this.#active = this.#order[position] ?? -1;
  }

  select(position: number): void {
    this.goTo(position);
    this.#anchor = this.#active;
    this.#selected.fill(0);
    this.#mark(position, position);
    this.#changed();
  }

  toggle(position: number): void {
    this.goTo(position);
    this.#anchor = this.#active;
    if (this.#active >= 0) this.#selected[this.#active]! ^= 1;
    this.#changed();
  }

  /** Selects everything between the anchor and a position. */
  extend(position: number, keepOthers = false): void {
    if (this.#anchor < 0) this.#anchor = this.#order[Math.max(0, this.active)] ?? -1;
    this.goTo(position);
    if (!keepOthers) this.#selected.fill(0);
    const from = this.#positions[this.#anchor] ?? 0;
    this.#mark(Math.min(from, position), Math.max(from, position));
    this.#changed();
  }

  selectAll(): void {
    this.#selected.fill(1);
    if (this.#active < 0) this.goTo(0);
    this.#changed();
  }

  /** Selects the items that fulfil a condition and moves to the first of them. */
  selectWhere(condition: (item: T) => boolean): void {
    this.#items.forEach((item, index) => (this.#selected[index] = condition(item) ? 1 : 0));
    const first = this.#order.find((index) => this.#selected[index] === 1);
    if (first !== undefined) this.#active = this.#anchor = first;
    this.#changed();
  }

  clear(): void {
    this.#selected.fill(0);
    this.#changed();
  }

  #mark(from: number, to: number): void {
    for (const index of this.#order.subarray(from, to + 1)) this.#selected[index] = 1;
  }

  #changed(): void {
    let count = 0;
    for (const flag of this.#selected) count += flag;
    this.#count = count;
    this.#changes += 1;
  }
}

function identity(length: number): Uint32Array {
  const order = new Uint32Array(length);
  for (let i = 0; i < length; i++) order[i] = i;
  return order;
}
