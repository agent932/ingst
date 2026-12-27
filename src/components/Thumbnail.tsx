import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';

// Frames are decoded by a separate process each, so only a few at a time.
const MAX_AT_ONCE = 4;
let running = 0;
const queue: (() => void)[] = [];

async function load(path: string, isWanted: () => boolean): Promise<string | null> {
  if (running >= MAX_AT_ONCE) await new Promise<void>(resolve => queue.push(resolve));
  running++;
  try {
    return isWanted() ? await invoke<string | null>('get_thumbnail', { path }) : null;
  } catch {
    return null;
  } finally {
    running--;
    queue.shift()?.();
  }
}

/** A preview of the file, or its extension when there is none to show. */
export default function Thumbnail({ path }: { path: string }) {
  const [src, setSrc] = useState<string | null>(null);

  useEffect(() => {
    let wanted = true;
    void load(path, () => wanted).then(result => wanted && setSrc(result));
    return () => {
      wanted = false;
    };
  }, [path]);

  if (src) return <img src={src} alt="" className="w-14 h-9 object-cover" />;
  return (
    <span className="w-14 h-9 flex items-center justify-center bg-waiting border border-line text-[11px] text-soft uppercase">
      {path.split('.').pop()?.slice(0, 4)}
    </span>
  );
}
