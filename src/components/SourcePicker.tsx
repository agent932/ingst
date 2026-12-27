import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { Source, Volume } from '../types';
import { formatSize } from '../utils/formatters';

const POLL_MS = 3000;

export const toSource = (volume: Volume): Source => ({ path: volume.path, label: volume.name, isVolume: true });

/** Connected cards and drives, kept current so a card shows up when plugged in. */
export default function SourcePicker({ exclude, onPick, onBrowse }: {
  /** Paths not to offer: the library's drive, and sources already chosen. */
  exclude: (path: string) => boolean;
  onPick: (source: Source) => void;
  onBrowse: () => void;
}) {
  const [volumes, setVolumes] = useState<Volume[]>([]);

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout>;
    let stopped = false;
    // Waits for each answer before asking again, so a drive that is slow to
    // respond cannot pile up requests.
    const poll = async () => {
      try {
        const found = await invoke<Volume[]>('get_mounted_volumes');
        if (!stopped) setVolumes(found);
      } catch (e) {
        console.error('Could not list drives:', e);
      }
      if (!stopped) timer = setTimeout(poll, POLL_MS);
    };
    void poll();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, []);

  const offered = volumes
    .filter(v => !exclude(v.path))
    .sort((a, b) => Number(b.is_removable) - Number(a.is_removable));

  return (
    <div className="space-y-3">
      {offered.map(v => (
        <button
          key={v.path}
          type="button"
          onClick={() => onPick(toSource(v))}
          className="w-full p-4 flex items-center justify-between gap-4 text-left border border-edge hover:border-accent hover:bg-accent/5"
        >
          <span className="min-w-0">
            <span className="block text-base font-semibold truncate">{v.name}</span>
            <span className="block font-mono text-[13px] text-soft truncate">{v.path}</span>
          </span>
          <span className="font-mono text-[13px] text-soft whitespace-nowrap">
            {formatSize(Math.max(0, v.total_space - v.free_space))} used
          </span>
        </button>
      ))}
      {offered.length === 0 && (
        <p className="p-4 border border-dashed border-edge text-soft">
          No cards or drives found. Plug one in and it will appear here.
        </p>
      )}
      <button type="button" onClick={onBrowse} className="btn">Choose a folder</button>
    </div>
  );
}
