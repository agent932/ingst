import { memo } from 'react';
import type { CellState } from '../utils/ledger';

const STYLES: Record<CellState, string> = {
  done: 'bg-accent border-accent',
  copying: 'bg-ink border-ink',
  waiting: 'bg-waiting border-edge',
  known: 'bg-known border-known',
  out: 'border-warn border-2',
  preview: 'border-line',
  error: 'bg-danger border-danger',
};

const LEGEND: [CellState, string][] = [
  ['done', 'Verified'],
  ['copying', 'Copying'],
  ['waiting', 'Waiting'],
  ['known', 'Already in library'],
  ['out', 'Not included'],
  ['preview', 'Camera preview'],
  ['error', 'Problem'],
];

const Cell = memo(({ state }: { state: CellState }) => (
  <div className={`aspect-square border ${STYLES[state]}`} />
));

/** One square per file on the card, filling in as each is verified. */
export default function FileMap({ cells, label }: { cells: CellState[]; label: string }) {
  const present = new Set(cells);
  const columns = cells.length > 240 ? 40 : 30;

  return (
    <div className="space-y-3">
      <div
        role="img"
        aria-label={label}
        className="grid gap-[3px]"
        style={{ gridTemplateColumns: `repeat(${columns}, minmax(0, 1fr))` }}
      >
        {cells.map((state, i) => <Cell key={i} state={state} />)}
      </div>
      <div className="flex flex-wrap gap-x-5 gap-y-1 text-soft text-[13px]">
        {LEGEND.filter(([state]) => present.has(state)).map(([state, name]) => (
          <span key={state} className="flex items-center gap-2">
            <span aria-hidden="true" className={`w-3 h-3 border ${STYLES[state]}`} />
            {name}
          </span>
        ))}
      </div>
    </div>
  );
}
