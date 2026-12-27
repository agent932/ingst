// Accounts for every file found on the card. The screen's one promise, that a
// card is safe to format, is decided here and nowhere else, so it can be tested
// without a window.

import type { IngestPlan, IngestResult, LeftOutFile, Operation, Source } from '../types';

export type FileState =
  | 'known' // already in the library, confirmed byte for byte
  | 'waiting'
  | 'copying'
  | 'done'
  | 'error';

/** A square on the map: a planned file, or one that is not in the plan. */
export type CellState = FileState | 'preview' | 'out';

export function initialStates(plan: IngestPlan): FileState[] {
  return plan.operations.map(op => (op.action === 'skip' ? 'known' : 'waiting'));
}

export interface Ledger {
  total: number;
  known: number;
  done: number;
  waiting: number;
  errors: number;
  unrecognised: LeftOutFile[];
  unreadable: LeftOutFile[];
  previews: LeftOutFile[];
}

export function buildLedger(plan: IngestPlan, states: FileState[]): Ledger {
  const count = (state: FileState) => states.filter(s => s === state).length;
  const left = (reason: LeftOutFile['reason']) => plan.left_out.filter(f => f.reason === reason);
  return {
    total: plan.operations.length + plan.left_out.length,
    known: count('known'),
    done: count('done'),
    waiting: count('waiting') + count('copying'),
    errors: count('error'),
    unrecognised: left('unrecognised'),
    unreadable: left('unreadable'),
    previews: left('preview'),
  };
}

export const files = (n: number) => `${n.toLocaleString()} file${n === 1 ? '' : 's'}`;

export const isInside = (path: string, folder: string) => {
  const clean = (p: string) => p.replace(/[\\/]+$/, '').replace(/\\/g, '/').toLowerCase() + '/';
  return clean(path).startsWith(clean(folder));
};

export interface Verdict {
  tone: 'safe' | 'pending' | 'problem';
  title: string;
  detail: string;
}

export function judge(
  ledger: Ledger,
  sources: Source[],
  destination: string,
  result: IngestResult | null,
): Verdict {
  // "Format" only makes sense for a whole card, and formatting one that also
  // holds the library would destroy both copies.
  const formattable =
    sources.length > 0 &&
    sources.every(s => s.isVolume && !isInside(destination, s.path));
  const notYet = formattable ? "Don't format yet" : 'Not finished yet';

  if (ledger.total === 0) {
    return { tone: 'pending', title: 'No files found', detail: 'There is nothing here to ingest.' };
  }
  if (ledger.errors > 0 || (result && result.error_count > 0)) {
    const n = Math.max(ledger.errors, result?.error_count ?? 0);
    return { tone: 'problem', title: notYet, detail: `${files(n)} could not be ingested.` };
  }
  if (ledger.unreadable.length > 0) {
    return {
      tone: 'problem',
      title: notYet,
      detail: `${ledger.unreadable.length.toLocaleString()} item${ledger.unreadable.length === 1 ? '' : 's'} could not be read.`,
    };
  }
  if (ledger.waiting > 0 || result?.cancelled) {
    const n = ledger.waiting + ledger.unrecognised.length;
    return {
      tone: 'pending',
      title: notYet,
      detail: `${files(n)} ${n === 1 ? 'is' : 'are'} not in your library yet.`,
    };
  }
  if (ledger.unrecognised.length > 0) {
    const n = ledger.unrecognised.length;
    return {
      tone: 'pending',
      title: notYet,
      detail: `Your media is in your library. ${files(n)} of other kinds ${n === 1 ? 'is' : 'are'} not.`,
    };
  }

  const kept = ledger.known + ledger.done;
  const previews = ledger.previews.length;
  if (kept === 0) {
    return { tone: 'pending', title: notYet, detail: 'Only camera previews were found here.' };
  }
  return {
    tone: 'safe',
    title: formattable ? 'Safe to format' : 'Everything is in your library',
    detail:
      `${files(kept)} checked in your library.` +
      (previews ? ` ${previews.toLocaleString()} camera preview${previews === 1 ? '' : 's'} left behind.` : ''),
  };
}

export interface Folder {
  path: string;
  /** Positions in `plan.operations`. */
  indexes: number[];
  size: number;
}

/** Group what will be written by destination folder, in the order planned. */
export function groupByFolder(plan: IngestPlan, destination: string): Folder[] {
  const folders = new Map<string, Folder>();
  const root = destination.replace(/[\\/]+$/, '');

  plan.operations.forEach((op, index) => {
    if (op.action === 'skip') return;
    const dir = op.dest_path.replace(/[\\/][^\\/]*$/, '');
    const path = (dir.startsWith(root) ? dir.slice(root.length + 1) : dir).replace(/\\/g, '/');
    const folder = folders.get(path) ?? { path, indexes: [], size: 0 };
    folder.indexes.push(index);
    folder.size += op.size;
    folders.set(path, folder);
  });

  return [...folders.values()];
}

/** Whichever state most needs to be seen wins a square shared by several files. */
const PRIORITY: CellState[] = ['error', 'copying', 'out', 'waiting', 'done', 'known', 'preview'];

/**
 * Squares for the map. Past `limit` files each square stands for several, since
 * thousands of them are both unreadable and slow to draw.
 */
export function buildCells(
  plan: IngestPlan,
  states: FileState[],
  limit = 600,
): { cells: CellState[]; perCell: number } {
  const all: CellState[] = [
    ...states,
    ...plan.left_out.map((f): CellState =>
      f.reason === 'preview' ? 'preview' : f.reason === 'unreadable' ? 'error' : 'out'),
  ];
  const perCell = Math.max(1, Math.ceil(all.length / limit));
  if (perCell === 1) return { cells: all, perCell };

  const cells: CellState[] = [];
  for (let i = 0; i < all.length; i += perCell) {
    const group = all.slice(i, i + perCell);
    cells.push(PRIORITY.find(state => group.includes(state))!);
  }
  return { cells, perCell };
}

const DATE_WARN_DAYS = 14;

/**
 * Files dated further than two weeks from today are worth querying. A camera
 * that has lost its clock usually reports a date years out, so this catches the
 * real failure comfortably. Footage genuinely shot a while ago trips it too,
 * which is why it only ever asks a question and never blocks.
 */
export function findDateOutliers(plan: IngestPlan, now = Date.now()) {
  const dated = plan.operations
    .filter(op => op.action !== 'skip' && op.capture_date)
    // No timezone suffix, so this parses as local, which is what folders use.
    .map(op => Date.parse(op.capture_date!))
    .filter(t => !Number.isNaN(t));
  const odd = dated.filter(t => Math.abs(now - t) > DATE_WARN_DAYS * 86_400_000);
  if (odd.length === 0) return null;

  const oldest = odd.reduce((a, b) => Math.min(a, b));
  const newest = odd.reduce((a, b) => Math.max(a, b));
  return { count: odd.length, all: odd.length === dated.length, oldest, newest, future: newest > now };
}

/**
 * The same plan, copying or moving instead. Where files go does not depend on
 * which, so switching never needs the card to be read again.
 */
export function withOperation(plan: IngestPlan, operation: Operation): IngestPlan {
  return {
    ...plan,
    operations: plan.operations.map(op =>
      op.action === 'skip' || op.is_sidecar ? op : { ...op, action: operation }),
  };
}
