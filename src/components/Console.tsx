import { useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { useStore } from '../store/useStore';
import type { Source, Volume } from '../types';
import { buildCells, buildLedger, files, findDateOutliers, groupByFolder, isInside, judge } from '../utils/ledger';
import { formatDuration, formatSize, todayLocal } from '../utils/formatters';
import { getFileName } from '../utils/paths';
import FileMap from './FileMap';
import FolderTable from './FolderTable';
import Modal from './Modal';
import Segmented from './Segmented';
import SettingsModal from './SettingsModal';
import SourcePicker, { toSource } from './SourcePicker';
import StatusPanel from './StatusPanel';

const reportError = (e: unknown) => useStore.setState({ error: String(e) });

export default function Console() {
  const store = useStore();
  const {
    sources, destination, destInfo, operation, forceDate, plan, isPlanning, fileStates, phase, isPaused,
    isStopping, progress, bytesPerSecond, result, error,
  } = store;
  const [showSettings, setShowSettings] = useState(false);
  const [isAdding, setIsAdding] = useState(false);

  const running = phase === 'running';
  const ledger = useMemo(() => plan && buildLedger(plan, fileStates), [plan, fileStates]);
  const map = useMemo(() => plan && buildCells(plan, fileStates), [plan, fileStates]);
  const folders = useMemo(() => (plan ? groupByFolder(plan, destination) : []), [plan, destination]);
  const outliers = useMemo(() => plan && findDateOutliers(plan), [plan]);
  const verdict = ledger && judge(ledger, sources, destination, result);

  const pickLibrary = async () => {
    try {
      const path = await open({ directory: true, title: 'Choose your library', defaultPath: destination || undefined });
      if (path) store.setDestination(path);
    } catch (e) {
      reportError(e);
    }
  };

  const pick = (source: Source) => {
    setIsAdding(false);
    store.addSource(source);
  };

  const browseSource = async () => {
    try {
      const path = await open({ directory: true, title: 'Choose a folder to ingest' });
      if (!path) return;
      // A card chosen through the folder dialog is still a card.
      const volumes = await invoke<Volume[]>('get_mounted_volumes').catch(() => []);
      const volume = volumes.find(v => v.path === path);
      pick(volume ? toSource(volume) : { path, label: getFileName(path), isVolume: false });
    } catch (e) {
      reportError(e);
    }
  };

  const picker = (
    <SourcePicker
      exclude={path => isInside(destination, path) || sources.some(s => s.path === path)}
      onPick={pick}
      onBrowse={browseSource}
    />
  );

  const activity = () => {
    if (!plan) return '';
    if (running) {
      if (isStopping) return 'Finishing the files in progress';
      if (isPaused) {
        return fileStates.includes('copying') ? 'Pausing after the files in progress' : 'Paused';
      }
      if (progress?.status === 'verifying') return `Verifying ${getFileName(progress.current_file)}`;
      if (!progress || bytesPerSecond === 0) return 'Starting';
      const left = (progress.total_bytes - progress.bytes_copied) / bytesPerSecond;
      return `${formatSize(bytesPerSecond)}/s, ${formatDuration(left)} left`;
    }
    if (phase === 'finished') return progress ? `${formatSize(progress.bytes_copied)} verified` : '';
    return plan.total_files ? `${formatSize(plan.total_size)} to ${operation}` : 'Nothing new to ingest';
  };

  const date = (t: number) => new Date(t).toLocaleDateString();

  return (
    <div className="h-full flex flex-col">
      <header className="flex flex-wrap items-center gap-3 px-6 py-3 border-b border-line">
        {/* Same geometry as src-tauri/icons/icon.svg, so the mark in the window
            matches the one in the Dock. No tile: the header already is one. */}
        <svg className="h-7 w-auto" viewBox="11 8 42 50" aria-hidden="true">
          <path className="fill-accent" d="M24 10 H40 V25 H49 L32 41 L15 25 H24 Z" />
          <rect x="13" y="47" width="38" height="9" rx="4.5" className="fill-known" />
        </svg>
        <h1 className="mr-auto text-[17px] font-semibold">Ingst</h1>
        <Segmented
          label="Copy or move"
          value={operation}
          onChange={store.setOperation}
          disabled={running}
          options={[{ value: 'copy', label: 'Copy' }, { value: 'move', label: 'Move' }]}
        />
        <Segmented
          label="Date folders"
          value={forceDate ? 'today' : 'files'}
          onChange={value => store.setForceDate(value === 'today' ? todayLocal() : null)}
          disabled={running}
          options={[{ value: 'files', label: 'File dates' }, { value: 'today', label: 'Use today' }]}
        />
        <button type="button" className="btn" onClick={() => setShowSettings(true)}>Settings</button>
      </header>

      <section aria-label="Route" className="grid grid-cols-[1fr_auto_1fr] items-center border-b border-line">
        <div className="min-w-0 px-6 py-4 flex items-center justify-between gap-4">
          <div className="min-w-0">
            <p className="text-soft">From</p>
            {sources.length === 0 && <p className="text-lg text-soft">Nothing chosen yet</p>}
            {sources.map(s => (
              <p key={s.path} className="flex items-center gap-2 font-mono text-[17px] font-medium">
                <span className="truncate" title={s.path}>{s.path}</span>
                <button
                  type="button"
                  aria-label={`Remove ${s.path}`}
                  disabled={running}
                  onClick={() => store.removeSource(s.path)}
                  className="w-6 h-6 shrink-0 text-soft hover:text-ink disabled:opacity-40"
                >
                  ×
                </button>
              </p>
            ))}
            {ledger && <p className="font-mono text-[13px] text-soft">{files(ledger.total)}</p>}
          </div>
          {sources.length > 0 && (
            <button type="button" className="btn shrink-0" disabled={running} onClick={() => setIsAdding(true)}>
              Add another
            </button>
          )}
        </div>
        <svg className="w-10 h-4 stroke-accent" viewBox="0 0 40 16" fill="none" strokeWidth="2" aria-hidden="true">
          <path d="M0 8H37M30 1l7 7-7 7" />
        </svg>
        <div className="min-w-0 px-6 py-4 flex items-center justify-between gap-4">
          <div className="min-w-0">
            <p className="text-soft">To library</p>
            {destination
              ? <p className="font-mono text-[17px] font-medium truncate" title={destination}>{destination}</p>
              : <p className="text-lg text-soft">Nothing chosen yet</p>}
            {destInfo && (
              <p className="font-mono text-[13px] text-soft">
                {destInfo.writable === false
                  ? <span className="text-danger">Can't write here</span>
                  : <>
                      {destInfo.free_space !== null && `${formatSize(destInfo.free_space)} free`}
                      {!destInfo.exists && ' (will be created)'}
                    </>}
              </p>
            )}
          </div>
          <button
            type="button"
            className={destination ? 'btn shrink-0' : 'btn-primary shrink-0'}
            disabled={running}
            onClick={pickLibrary}
          >
            {destination ? 'Change' : 'Choose library'}
          </button>
        </div>
      </section>

      {error && (
        <div role="alert" className="flex items-center justify-between gap-4 px-6 py-3 border-b border-danger text-danger">
          <p className="break-words min-w-0">{error}</p>
          {!running && <button type="button" className="btn shrink-0" onClick={store.replan}>Try again</button>}
        </div>
      )}

      {plan && ledger && map && verdict ? (
        <main className="flex-1 min-h-0 grid grid-cols-[minmax(0,1fr)_320px]">
          <div className="p-6 space-y-6 overflow-y-auto">
            {result?.log_warning && (
              <p role="alert" className="p-4 border border-warn text-warn">
                Your files are in the library, but the record of this ingest is incomplete. {result.log_warning}
              </p>
            )}
            {result && result.errors.length > 0 && (
              <section className="p-4 border border-danger">
                <h2 className="font-semibold text-danger mb-2">
                  {files(result.errors.length)} could not be ingested
                </h2>
                <ul className="max-h-40 overflow-y-auto font-mono text-[13px] space-y-1 break-words">
                  {result.errors.map(message => <li key={message}>{message}</li>)}
                </ul>
              </section>
            )}
            {phase === 'ready' && outliers && !forceDate && (
              <section className="p-4 flex items-center justify-between gap-4 border border-warn">
                <div>
                  <p className="font-semibold text-warn">
                    {outliers.all ? 'These files are' : `${files(outliers.count)} ${outliers.count === 1 ? 'is' : 'are'}`} dated{' '}
                    {outliers.future ? 'in the future' : 'more than two weeks ago'}
                  </p>
                  <p className="text-soft">
                    {date(outliers.oldest)}
                    {date(outliers.newest) !== date(outliers.oldest) && ` to ${date(outliers.newest)}`}.
                    That's fine for old footage, but a camera that lost its clock looks the same.
                  </p>
                </div>
                <button type="button" className="btn shrink-0" onClick={() => store.setForceDate(todayLocal())}>
                  Use today
                </button>
              </section>
            )}

            <section className="space-y-3">
              <div className="flex flex-wrap items-baseline justify-between gap-x-6">
                <h2 className="text-base font-semibold">
                  Every file found
                  {map.perCell > 1 && (
                    <span className="font-normal text-soft text-[13px]"> (each square is {map.perCell} files)</span>
                  )}
                </h2>
                <p className="font-mono text-[13px] text-soft truncate">{activity()}</p>
              </div>
              <FileMap
                cells={map.cells}
                label={`${(ledger.known + ledger.done).toLocaleString()} of ${files(ledger.total)} in your library`}
              />
            </section>

            {plan.operations.length > 0 && (
              <section className="space-y-3">
                <h2 className="text-base font-semibold">Where they go</h2>
                <FolderTable plan={plan} folders={folders} states={fileStates} />
              </section>
            )}
          </div>
          <StatusPanel ledger={ledger} verdict={verdict} />
        </main>
      ) : (
        <main className="flex-1 overflow-y-auto p-6">
          <div className="max-w-xl mx-auto pt-8">
            {isPlanning ? (
              <div role="status">
                <h2 className="text-xl font-semibold">Checking every file</h2>
                <p className="mt-1 text-soft">
                  Reading dates and comparing with your library. A card you have ingested before takes longer,
                  because each file is compared in full.
                </p>
                <div className="mt-5 h-1 overflow-hidden bg-line">
                  <div className="h-full w-1/3 bg-accent motion-safe:animate-pulse" />
                </div>
              </div>
            ) : sources.length === 0 ? (
              <>
                <h2 className="mb-4 text-xl font-semibold">What do you want to ingest?</h2>
                {picker}
              </>
            ) : !destination && (
              <>
                <h2 className="text-xl font-semibold">Where is your library?</h2>
                <p className="mt-1 mb-4 text-soft">
                  Files are sorted into year, month and camera folders inside it. Ingst remembers it for next time.
                </p>
                <button type="button" className="btn-primary" onClick={pickLibrary}>Choose library</button>
              </>
            )}
          </div>
        </main>
      )}

      {showSettings && <SettingsModal onClose={() => setShowSettings(false)} />}
      {isAdding && (
        <Modal label="Add another source" onClose={() => setIsAdding(false)}>
          <h2 className="mb-4 text-lg font-semibold">Add another source</h2>
          {picker}
          <div className="mt-5 text-right">
            <button type="button" className="btn" onClick={() => setIsAdding(false)}>Close</button>
          </div>
        </Modal>
      )}
    </div>
  );
}
