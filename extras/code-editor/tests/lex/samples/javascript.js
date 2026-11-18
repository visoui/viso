// @ts-check
import { readFile } from 'fs/promises';

/**
 * Doc comment.
 */
export class Store extends Base {
  static #count = 0;
  constructor(items = []) {
    super();
    this.items = items;
  }

  async load(path) {
    const text = await readFile(path, 'utf8');
    const re = /^\s*(\w+)=(.*)$/gm;
    const total = this.items.length / 2 / 3;
    const msg = `loaded ${this.items.length} from ${path.split('/').map((p) => `[${p}]`)}`;
    const multi = `first
second ${total}
third`;
    return { ok: true, "quoted": null, msg, re, n: 0x1fn };
  }
}

const MAX_SIZE = 1024;
function helper(a, b) { return a === b ? undefined : NaN; }
