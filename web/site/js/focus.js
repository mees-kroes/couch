// Focus rules for the TV. No DOM in here, so Node can test it.
//
// A screen body is a list of zones from top to bottom. A zone is one horizontal line of items.
//   start    the first column to use
//   grid     zones with the same grid name keep the column, like a keyboard or a wall of cards
//   place    inside a grid of mixed widths: where the middle of an item is, so up and down go to the nearest
//   stretch  a line of wider keys inside a grid, so the column is scaled and not copied
// Every other zone remembers its own column.

export class FocusGrid {
  // top: the row where Back stops climbing and leaves.
  constructor(zones, start = 0, top = 0) {
    this.zones = zones;
    this.top = top;
    this.cols = new Map(zones.map((z) => [z.id, z.start ?? 0]));
    this.row = 0;
    this.goto(start);
  }

  get zone() { return this.zones[this.row]; }

  get col() { return this.zone ? this.cols.get(this.zone.id) : 0; }

  colOf(id) { return this.cols.get(id); }

  append(zone) {
    this.zones.push(zone);
    this.cols.set(zone.id, zone.start ?? 0);
  }

  // Forgets every zone from this row on.
  truncate(row) {
    for (const zone of this.zones.splice(row)) this.cols.delete(zone.id);
    this.goto(this.row);
  }

  goto(row, col) {
    if (!this.zones.length) return;
    this.row = Math.max(0, Math.min(this.zones.length - 1, row));
    if (this.zone.length === 0) this.row = Math.max(0, this.zones.findIndex((z) => z.length > 0));
    if (col !== undefined) this.cols.set(this.zone.id, this.clamp(this.zone, col));
  }

  clamp(zone, col) { return Math.max(0, Math.min(zone.length - 1, col)); }

  resize(id, length, col = this.cols.get(id)) {
    const zone = this.zones.find((z) => z.id === id);
    zone.length = length;
    this.cols.set(id, this.clamp(zone, col));
  }

  // Returns true when focus moved and false at an edge.
  move(dir) {
    if (!this.zone) return false;
    if (dir === 'left' || dir === 'right') {
      const next = this.clamp(this.zone, this.col + (dir === 'right' ? 1 : -1));
      if (next === this.col) return false;
      this.cols.set(this.zone.id, next);
      return true;
    }
    const step = dir === 'down' ? 1 : -1;
    let row = this.row + step;
    while (this.zones[row] && this.zones[row].length === 0) row += step;
    if (!this.zones[row]) return false;
    const from = this.zone;
    const col = this.col;
    this.row = row;
    const to = this.zone;
    if (to.grid && to.grid === from.grid && to.place && from.place) {
      const off = (i) => Math.abs(to.place(i) - from.place(col));
      let near = 0;
      for (let i = 1; i < to.length; i++) if (off(i) < off(near)) near = i;
      this.cols.set(to.id, near);
    } else if (to.grid && to.grid === from.grid) {
      const same = to.stretch || from.stretch ? Math.floor(((col + 0.5) * to.length) / from.length) : col;
      this.cols.set(to.id, this.clamp(to, same));
    }
    return true;
  }

  // Back climbs to the top row, then leaves.
  back() {
    if (this.row <= this.top) return 'leave';
    this.goto(this.top);
    return 'top';
  }

  snapshot() { return { row: this.row, zone: this.zone?.id ?? null, cols: [...this.cols] }; }

  restore(snap) {
    if (!snap) return;
    for (const [id, col] of snap.cols) {
      const zone = this.zones.find((z) => z.id === id);
      if (zone && zone.length) this.cols.set(id, this.clamp(zone, col));
    }
    const byId = snap.zone ? this.zones.findIndex((z) => z.id === snap.zone) : -1;
    this.goto(byId >= 0 ? byId : snap.row);
  }
}

// A body with the menu rail beside it. Left at a left edge opens the rail, on the current page.
export class ScreenFocus {
  // edge(dir) may use up a press at an edge of the body, for example to turn the featured set.
  constructor(body, { rail = [], current, edge = () => false, direct = false } = {}) {
    this.body = body;
    this.rail = rail;
    this.current = Math.max(0, rail.indexOf(current));
    this.at = this.current;
    this.open = false;
    this.edge = edge;
    this.direct = direct;
  }

  move(dir) {
    if (this.open) {
      if (dir === 'right') { this.open = false; return true; }
      if (dir === 'left') return false;
      const next = Math.max(0, Math.min(this.rail.length - 1, this.at + (dir === 'down' ? 1 : -1)));
      if (next === this.at) return false;
      this.at = next;
      return true;
    }
    if (this.body.move(dir) || this.edge(dir)) return true;
    if (dir !== 'left' || !this.rail.length) return false;
    this.open = true;
    this.at = this.current;
    return true;
  }

  // Back closes the rail first. `direct` screens then leave at once, others climb to the top first.
  back() {
    if (this.open) { this.open = false; return 'rail'; }
    return this.direct ? 'leave' : this.body.back();
  }
}

// Two-column TV search focus: field + words on the left, scrolling 3-column card wall on the right.
// Left rows: [{ id, length, x: (col) => px, y: px }].
// Wall lines: [{ id, length, top: px, headTop: px, bottom: px }].
export class SearchFocus {
  constructor({ left = [], wall = [], viewH = 992, startRow = 0, startCol = 0 } = {}) {
    this.left = left;
    this.wall = wall;
    this.viewH = viewH;
    this.side = 'left';
    this.leftRow = 0;
    this.leftCol = 0;
    this.wallRow = 0;
    this.wallCol = 0;
    this.wallY = 0;
    this.gotoLeft(startRow, startCol);
  }

  get row() { return this.side === 'wall' ? this.wallRow : this.leftRow; }

  get col() { return this.side === 'wall' ? this.wallCol : this.leftCol; }

  get zone() { return this.side === 'wall' ? (this.wall[this.wallRow] ?? null) : (this.left[this.leftRow] ?? null); }

  clampLeft() {
    if (!this.left.length) { this.leftRow = 0; this.leftCol = 0; return; }
    let r = Math.max(0, Math.min(this.left.length - 1, this.leftRow));
    while (r > 0 && !this.left[r].length) r -= 1;
    if (!this.left[r].length) r = Math.max(0, this.left.findIndex((z) => z.length > 0));
    this.leftRow = r;
    const len = this.left[r]?.length ?? 0;
    this.leftCol = len ? Math.max(0, Math.min(len - 1, this.leftCol)) : 0;
  }

  clampWall() {
    if (!this.wall.length) { this.wallRow = 0; this.wallCol = 0; this.wallY = 0; return false; }
    let r = Math.max(0, Math.min(this.wall.length - 1, this.wallRow));
    while (r > 0 && !this.wall[r].length) r -= 1;
    if (!this.wall[r].length) r = this.wall.findIndex((z) => z.length > 0);
    if (r < 0) { this.wallRow = 0; this.wallCol = 0; this.wallY = 0; return false; }
    this.wallRow = r;
    this.wallCol = Math.max(0, Math.min(this.wall[r].length - 1, this.wallCol));
    return true;
  }

  maxWallY() {
    if (!this.wall.length) return 0;
    return Math.max(0, this.wall[this.wall.length - 1].bottom - this.viewH);
  }

  keepWallInView() {
    const line = this.wall[this.wallRow];
    if (!line) { this.wallY = 0; return; }
    const maxY = this.maxWallY();
    if (this.wallY > maxY) this.wallY = maxY;
    const top = line.headTop ?? line.top;
    const bottom = line.bottom;
    if (top < this.wallY) this.wallY = Math.max(0, top);
    else if (bottom > this.wallY + this.viewH) this.wallY = Math.max(0, bottom - this.viewH);
  }

  gotoLeft(row, col = 0) {
    this.side = 'left';
    this.leftRow = row;
    this.leftCol = col;
    this.clampLeft();
  }

  gotoWall(row = 0, col = 0) {
    if (!this.wall.length) return false;
    this.side = 'wall';
    this.wallRow = row;
    this.wallCol = col;
    if (!this.clampWall()) { this.side = 'left'; return false; }
    this.keepWallInView();
    return true;
  }

  setLeft(left) {
    this.left = left;
    this.clampLeft();
  }

  setWall(wall, { resetScroll = false } = {}) {
    this.wall = wall;
    if (resetScroll) {
      this.wallY = 0;
      this.wallRow = 0;
      this.wallCol = 0;
    }
    if (!this.wall.length) {
      this.wallY = 0;
      this.wallRow = 0;
      this.wallCol = 0;
      if (this.side === 'wall') {
        this.side = 'left';
        this.clampLeft();
      }
      return;
    }
    if (this.side === 'wall') {
      if (!this.clampWall()) {
        this.side = 'left';
        this.clampLeft();
      } else {
        this.keepWallInView();
      }
    } else {
      const maxY = this.maxWallY();
      if (this.wallY > maxY) this.wallY = maxY;
    }
  }

  move(dir) {
    if (this.side === 'wall') {
      const cur = this.wall[this.wallRow];
      if (!cur) return false;
      if (dir === 'left') {
        if (this.wallCol > 0) { this.wallCol -= 1; return true; }
        const wallY = (cur.top + cur.bottom) / 2 - this.wallY;
        let best = -1;
        let bestDist = Infinity;
        for (let i = 0; i < this.left.length; i++) {
          const row = this.left[i];
          if (!row.length) continue;
          const dist = Math.abs((row.y ?? 0) - wallY);
          if (dist < bestDist) { bestDist = dist; best = i; }
        }
        if (best >= 0) {
          this.leftRow = best;
          this.leftCol = this.left[best].length - 1;
        } else {
          this.clampLeft();
        }
        this.side = 'left';
        return true;
      }
      if (dir === 'right') {
        if (this.wallCol < cur.length - 1) { this.wallCol += 1; return true; }
        return false;
      }
      const step = dir === 'down' ? 1 : -1;
      let next = this.wallRow + step;
      while (this.wall[next] && !this.wall[next].length) next += step;
      if (!this.wall[next]) return false;
      this.wallRow = next;
      this.wallCol = Math.min(this.wallCol, this.wall[next].length - 1);
      this.keepWallInView();
      return true;
    }

    const cur = this.left[this.leftRow];
    if (!cur) return false;
    if (dir === 'left') {
      if (this.leftCol > 0) { this.leftCol -= 1; return true; }
      return false;
    }
    if (dir === 'right') {
      if (this.leftCol < cur.length - 1) { this.leftCol += 1; return true; }
      if (!this.wall.length) return false;
      const leftY = cur.y ?? 0;
      let best = -1;
      let bestDist = Infinity;
      for (let i = 0; i < this.wall.length; i++) {
        const w = this.wall[i];
        if (!w.length) continue;
        const center = (w.top + w.bottom) / 2 - this.wallY;
        const dist = Math.abs(center - leftY);
        if (dist < bestDist) { bestDist = dist; best = i; }
      }
      if (best < 0) return false;
      this.side = 'wall';
      this.wallRow = best;
      this.wallCol = 0;
      this.keepWallInView();
      return true;
    }
    const step = dir === 'down' ? 1 : -1;
    let next = this.leftRow + step;
    while (this.left[next] && !this.left[next].length) next += step;
    if (!this.left[next]) return false;
    const to = this.left[next];
    let near = 0;
    if (cur.x && to.x) {
      const fromX = cur.x(this.leftCol);
      let bestDist = Math.abs(to.x(0) - fromX);
      for (let i = 1; i < to.length; i++) {
        const d = Math.abs(to.x(i) - fromX);
        if (d < bestDist) { bestDist = d; near = i; }
      }
    } else {
      near = Math.min(this.leftCol, to.length - 1);
    }
    this.leftRow = next;
    this.leftCol = near;
    return true;
  }

  back() {
    if (this.side === 'wall') {
      this.clampLeft();
      this.side = 'left';
      return 'left';
    }
    return 'leave';
  }

  snapshot() {
    return {
      side: this.side,
      leftRow: this.leftRow,
      leftCol: this.leftCol,
      wallRow: this.wallRow,
      wallCol: this.wallCol,
      wallY: this.wallY,
    };
  }

  restore(snap) {
    if (!snap || typeof snap !== 'object') return;
    if (Number.isInteger(snap.leftRow)) this.leftRow = snap.leftRow;
    if (Number.isInteger(snap.leftCol)) this.leftCol = snap.leftCol;
    this.clampLeft();
    if (Number.isFinite(snap.wallY)) this.wallY = Math.max(0, snap.wallY);
    if (Number.isInteger(snap.wallRow)) this.wallRow = snap.wallRow;
    if (Number.isInteger(snap.wallCol)) this.wallCol = snap.wallCol;
    if (snap.side === 'wall' && this.wall.length && this.clampWall()) {
      this.side = 'wall';
      this.keepWallInView();
    } else {
      this.side = 'left';
    }
  }
}

// Live TV focus: list chips, kind chips, and a 4-column wall of n channel places. No DOM.
export class LiveFocus {
  constructor({ lists = 0, kinds = 0, total = 0, cols = 4, chosenList = 0, chosenKind = 0, area = null } = {}) {
    this.cols = Math.max(1, cols);
    this.lists = Math.max(0, lists);
    this.kinds = Math.max(0, kinds);
    this.total = Math.max(0, total);
    this.chosenList = this.clamp(chosenList, this.lists);
    this.chosenKind = this.clamp(chosenKind, this.kinds);
    this.listCol = this.chosenList;
    this.kindCol = this.chosenKind;
    this.wallRow = 0;
    this.wallCol = 0;
    this.area = area ?? (this.total > 0 ? 'wall' : this.lists > 0 ? 'lists' : this.kinds > 0 ? 'kinds' : 'wall');
    this.clampAll();
  }

  get rows() { return this.total > 0 ? Math.ceil(this.total / this.cols) : 0; }

  get index() { return this.area === 'wall' && this.total > 0 ? this.wallRow * this.cols + this.wallCol : -1; }

  get col() { return this.area === 'lists' ? this.listCol : this.area === 'kinds' ? this.kindCol : this.wallCol; }

  clamp(i, len) { return len > 0 ? Math.max(0, Math.min(len - 1, i)) : 0; }

  rowLength(r) {
    if (r < 0 || r >= this.rows) return 0;
    return Math.min(this.cols, this.total - r * this.cols);
  }

  clampAll() {
    this.chosenList = this.clamp(this.chosenList, this.lists);
    this.chosenKind = this.clamp(this.chosenKind, this.kinds);
    this.listCol = this.clamp(this.listCol, this.lists);
    this.kindCol = this.clamp(this.kindCol, this.kinds);
    if (this.total > 0) {
      this.wallRow = this.clamp(this.wallRow, this.rows);
      this.wallCol = this.clamp(this.wallCol, this.rowLength(this.wallRow));
    } else {
      this.wallRow = 0;
      this.wallCol = 0;
    }
    if (this.area === 'wall' && this.total === 0) {
      if (this.lists > 0) { this.area = 'lists'; this.listCol = this.chosenList; }
      else if (this.kinds > 0) { this.area = 'kinds'; this.kindCol = this.chosenKind; }
    } else if (this.area === 'kinds' && this.kinds === 0) {
      if (this.total > 0) { this.area = 'wall'; this.wallRow = 0; this.wallCol = 0; }
      else if (this.lists > 0) { this.area = 'lists'; this.listCol = this.chosenList; }
    } else if (this.area === 'lists' && this.lists === 0) {
      if (this.kinds > 0) { this.area = 'kinds'; this.kindCol = this.chosenKind; }
      else if (this.total > 0) { this.area = 'wall'; this.wallRow = 0; this.wallCol = 0; }
    }
  }

  set({ lists, kinds, total, chosenList, chosenKind } = {}) {
    if (lists !== undefined) this.lists = Math.max(0, lists);
    if (kinds !== undefined) this.kinds = Math.max(0, kinds);
    if (total !== undefined) this.total = Math.max(0, total);
    if (chosenList !== undefined) this.chosenList = chosenList;
    if (chosenKind !== undefined) this.chosenKind = chosenKind;
    this.clampAll();
  }

  gotoLists(col = this.chosenList) {
    if (!this.lists) return false;
    this.area = 'lists';
    this.listCol = this.clamp(col, this.lists);
    return true;
  }

  gotoKinds(col = this.chosenKind) {
    if (!this.kinds) return false;
    this.area = 'kinds';
    this.kindCol = this.clamp(col, this.kinds);
    return true;
  }

  gotoWall(index = 0) {
    if (!this.total) return false;
    const idx = this.clamp(index, this.total);
    this.area = 'wall';
    this.wallRow = Math.floor(idx / this.cols);
    this.wallCol = idx % this.cols;
    return true;
  }

  move(dir) {
    if (this.area === 'lists') {
      if (dir === 'left') {
        if (this.listCol > 0) { this.listCol -= 1; return true; }
        return false;
      }
      if (dir === 'right') {
        if (this.listCol < this.lists - 1) { this.listCol += 1; return true; }
        return false;
      }
      if (dir === 'down') {
        if (this.kinds > 0) { this.area = 'kinds'; this.kindCol = this.chosenKind; return true; }
        if (this.total > 0) { this.area = 'wall'; this.wallRow = 0; this.wallCol = 0; return true; }
      }
      return false;
    }

    if (this.area === 'kinds') {
      if (dir === 'left') {
        if (this.kindCol > 0) { this.kindCol -= 1; return true; }
        return false;
      }
      if (dir === 'right') {
        if (this.kindCol < this.kinds - 1) { this.kindCol += 1; return true; }
        return false;
      }
      if (dir === 'up') {
        if (this.lists > 0) { this.area = 'lists'; this.listCol = this.chosenList; return true; }
        return false;
      }
      if (dir === 'down') {
        if (this.total > 0) { this.area = 'wall'; this.wallRow = 0; this.wallCol = 0; return true; }
      }
      return false;
    }

    if (!this.total) return false;
    if (dir === 'left') {
      if (this.wallCol > 0) { this.wallCol -= 1; return true; }
      return false;
    }
    if (dir === 'right') {
      if (this.wallCol < this.rowLength(this.wallRow) - 1) { this.wallCol += 1; return true; }
      return false;
    }
    if (dir === 'up') {
      if (this.wallRow > 0) { this.wallRow -= 1; return true; }
      if (this.kinds > 0) { this.area = 'kinds'; this.kindCol = this.chosenKind; return true; }
      if (this.lists > 0) { this.area = 'lists'; this.listCol = this.chosenList; return true; }
      return false;
    }
    if (dir === 'down') {
      if (this.wallRow < this.rows - 1) {
        this.wallRow += 1;
        this.wallCol = Math.min(this.wallCol, this.rowLength(this.wallRow) - 1);
        return true;
      }
    }
    return false;
  }

  back() {
    if (this.area === 'wall') {
      if (this.lists > 0) {
        this.area = 'lists';
        this.listCol = this.chosenList;
        return 'lists';
      }
      if (this.kinds > 0) {
        this.area = 'kinds';
        this.kindCol = this.chosenKind;
        return 'kinds';
      }
    }
    return 'leave';
  }

  snapshot() {
    return {
      area: this.area,
      listCol: this.listCol,
      kindCol: this.kindCol,
      wallRow: this.wallRow,
      wallCol: this.wallCol,
      chosenList: this.chosenList,
      chosenKind: this.chosenKind,
    };
  }

  restore(snap) {
    if (!snap || typeof snap !== 'object') return;
    if (snap.area === 'lists' || snap.area === 'kinds' || snap.area === 'wall') this.area = snap.area;
    if (Number.isInteger(snap.chosenList)) this.chosenList = snap.chosenList;
    if (Number.isInteger(snap.chosenKind)) this.chosenKind = snap.chosenKind;
    if (Number.isInteger(snap.listCol)) this.listCol = snap.listCol;
    if (Number.isInteger(snap.kindCol)) this.kindCol = snap.kindCol;
    if (Number.isInteger(snap.wallRow)) this.wallRow = snap.wallRow;
    if (Number.isInteger(snap.wallCol)) this.wallCol = snap.wallCol;
    this.clampAll();
  }
}
