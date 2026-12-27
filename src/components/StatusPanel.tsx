import { invoke } from '@tauri-apps/api/core';
import { useStore } from '../store/useStore';
import type { LeftOutFile } from '../types';
import { files, type Ledger, type Verdict } from '../utils/ledger';
import { formatSize } from '../utils/formatters';
import { getDirName, getFileName } from '../utils/paths';

const TONES = {
  safe: 'text-accent border-accent',
  pending: 'text-warn border-warn',
  problem: 'text-danger border-danger',
};

const MAX_NAMES = 6;

function Names({ list }: { list: LeftOutFile[] }) {
  return (
    <ul className="font-mono text-[13px] text-soft">
      {list.slice(0, MAX_NAMES).map(f => (
        <li key={f.path} className="truncate" title={f.path}>{getFileName(f.path)}</li>
      ))}
      {list.length > MAX_NAMES && <li>and {(list.length - MAX_NAMES).toLocaleString()} more</li>}
    </ul>
  );
}

const openFolder = (path: string) =>
  invoke('open_folder', { path }).catch(e => useStore.setState({ error: `Could not open the folder: ${e}` }));

/** The running count, what is being left behind, and the one main button. */
export default function StatusPanel({ ledger, verdict }: { ledger: Ledger; verdict: Verdict }) {
  const {
    plan, phase, isPaused, isStopping, operation, destination, destInfo, result, includeUnrecognised,
    setIncludeUnrecognised, start, togglePause, cancel, nextCard, replan,
  } = useStore();
  if (!plan) return null;

  const running = phase === 'running';
  const free = destInfo?.free_space ?? null;
  const tooBig = free !== null && plan.total_size > free;
  // A move within one drive takes no extra room, so it is only a caution there.
  const blocked = (tooBig && operation === 'copy') || destInfo?.writable === false;
  const incomplete = phase === 'finished' && (ledger.waiting > 0 || ledger.errors > 0 || result === null);

  const counts: [string, number, string?][] = [
    ['Already there', ledger.known],
    ['Copied and verified', ledger.done],
    ['Still to do', ledger.waiting],
    ['Not included', ledger.unrecognised.length, 'text-warn'],
    ...(ledger.previews.length ? [['Camera previews', ledger.previews.length] as [string, number]] : []),
    ...(ledger.errors + ledger.unreadable.length
      ? [['Problems', ledger.errors + ledger.unreadable.length, 'text-danger'] as [string, number, string]]
      : []),
  ];

  return (
    <aside aria-label="Card status" className="min-h-0 flex flex-col bg-panel border-l border-line">
      <div className="flex-1 min-h-0 overflow-y-auto p-6 space-y-5">
        <div>
          <p className="font-mono text-5xl font-medium tabular-nums">
            {(ledger.known + ledger.done).toLocaleString()}
            <span className="text-xl text-soft"> / {ledger.total.toLocaleString()}</span>
          </p>
          <p className="text-soft">files confirmed in your library</p>
        </div>

        <dl className="font-mono text-[13px] border-b border-line">
          {counts.map(([name, n, tone]) => (
            <div key={name} className="flex justify-between py-2 border-t border-line">
              <dt className="text-soft">{name}</dt>
              <dd className={n > 0 ? tone : undefined}>{n.toLocaleString()}</dd>
            </div>
          ))}
        </dl>

        {(ledger.unrecognised.length > 0 || includeUnrecognised) && (
          <section className="space-y-2">
            <h2 className="font-semibold">
              {includeUnrecognised
                ? 'Including every kind of file'
                : `${files(ledger.unrecognised.length)} Ingst doesn't recognise`}
            </h2>
            {!includeUnrecognised && <Names list={ledger.unrecognised} />}
            <button
              type="button"
              disabled={running}
              onClick={() => setIncludeUnrecognised(!includeUnrecognised)}
              className="btn border-warn text-warn"
            >
              {includeUnrecognised ? 'Media files only' : 'Include them too'}
            </button>
          </section>
        )}

        {ledger.unreadable.length > 0 && (
          <section className="space-y-2">
            <h2 className="font-semibold text-danger">Could not be read</h2>
            <Names list={ledger.unreadable} />
          </section>
        )}

      </div>

      {/* Outside the scrolling part, so the answer and the button always show. */}
      <div className="p-6 pt-4 space-y-3 border-t border-line">
        {tooBig && (
          <p className="text-danger">
            {operation === 'copy'
              ? `Not enough space. This needs ${formatSize(plan.total_size)} and the library has ${formatSize(free!)} free.`
              : `This is ${formatSize(plan.total_size)} and the library has ${formatSize(free!)} free. It only fits if both are on the same drive.`}
          </p>
        )}
        <div role="status" className={`p-4 border ${TONES[verdict.tone]}`}>
          <p className="text-[17px] font-semibold">{verdict.title}</p>
          <p className="text-[13px] text-soft">{verdict.detail}</p>
        </div>

        {phase === 'finished' && (
          <div className="flex gap-2">
            <button type="button" className="btn flex-1" onClick={() => openFolder(destination)}>Open library</button>
            {result?.log_path && (
              <button type="button" className="btn flex-1" onClick={() => openFolder(getDirName(result.log_path))}>
                Open log
              </button>
            )}
          </div>
        )}

        <div className="flex gap-2">
          {running ? (
            <>
              <button type="button" className="btn-primary flex-1" disabled={isStopping} onClick={togglePause}>
                {isPaused ? 'Resume' : 'Pause'}
              </button>
              <button type="button" className="btn" disabled={isStopping} onClick={cancel}>
                {isStopping ? 'Stopping…' : 'Cancel'}
              </button>
            </>
          ) : incomplete ? (
            <>
              <button type="button" className="btn-primary flex-1" onClick={replan}>Check the card again</button>
              <button type="button" className="btn" onClick={nextCard}>Next card</button>
            </>
          ) : phase === 'finished' || plan.total_files === 0 ? (
            <button type="button" className="btn-primary flex-1" onClick={nextCard}>Start next card</button>
          ) : (
            <button type="button" className="btn-primary flex-1" disabled={blocked} onClick={start}>
              {operation === 'copy' ? 'Copy' : 'Move'} {files(plan.total_files)}
            </button>
          )}
        </div>
      </div>
    </aside>
  );
}
