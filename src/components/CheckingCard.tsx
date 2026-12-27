import type { PlanProgress } from '../types';
import { formatSize } from '../utils/formatters';

/** Shown while a card is checked, which can take as long as copying it. */
export default function CheckingCard({ progress }: { progress: PlanProgress | null }) {
  const total = progress?.files_total ?? 0;
  const done = progress?.files_done ?? 0;
  const within = progress && progress.file_size > 0 ? Math.min(1, progress.bytes_read / progress.file_size) : 0;
  const percent = total > 0 ? ((done + within) / total) * 100 : null;

  return (
    <div>
      <h2 className="text-xl font-semibold">Checking every file</h2>
      <p className="mt-1 text-soft">
        Nothing is copied yet. A card you have ingested before takes longer, because each file already in your
        library is compared in full.
      </p>
      <div
        className="mt-5 h-1 overflow-hidden bg-line"
        role="progressbar"
        aria-label="Checking every file"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={percent === null ? undefined : Math.floor(percent)}
      >
        <div
          className={`h-full bg-accent ${percent === null ? 'w-1/3 motion-safe:animate-pulse' : ''}`}
          style={percent === null ? undefined : { width: `${percent}%` }}
        />
      </div>
      {progress && (
        <div className="mt-3 font-mono text-sm text-soft">
          <p>
            {total > 0
              ? `Comparing file ${(done + 1).toLocaleString()} of ${total.toLocaleString()}`
              : `Reading dates, ${done.toLocaleString()} files so far`}
          </p>
          <p className="truncate" title={progress.current_file}>
            {progress.current_file}
            {progress.bytes_read > 0 &&
              `, ${formatSize(Math.min(progress.bytes_read, progress.file_size))} of ${formatSize(progress.file_size)}`}
          </p>
        </div>
      )}
    </div>
  );
}
