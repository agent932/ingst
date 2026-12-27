import { Fragment, useState } from 'react';
import type { IngestPlan } from '../types';
import type { FileState, Folder } from '../utils/ledger';
import { formatSize } from '../utils/formatters';
import { getFileName } from '../utils/paths';
import Thumbnail from './Thumbnail';

const MAX_LISTED = 100;

const STATE_LABEL: Record<FileState, string> = {
  known: 'In library',
  waiting: 'Waiting',
  copying: 'Copying',
  done: 'Verified',
  error: 'Failed',
};

/** Where everything is going. A row opens to show the files behind it. */
export default function FolderTable({ plan, folders, states }: {
  plan: IngestPlan;
  folders: Folder[];
  states: FileState[];
}) {
  const [open, setOpen] = useState<string | null>(null);

  const known = states.flatMap((state, i) => (state === 'known' ? [i] : []));
  const rows = [
    ...folders.map(f => ({ ...f, key: f.path, isKnown: false })),
    ...(known.length
      ? [{
          key: ' known',
          path: 'Already in your library',
          indexes: known,
          size: known.reduce((sum, i) => sum + plan.operations[i].size, 0),
          isKnown: true,
        }]
      : []),
  ];

  return (
    <table className="w-full font-mono text-[13px] border border-line">
      <thead>
        <tr className="text-soft text-right border-b border-line">
          <th scope="col" className="px-3 py-2 font-medium text-left">Folder</th>
          <th scope="col" className="px-3 py-2 font-medium">Files</th>
          <th scope="col" className="px-3 py-2 font-medium">Size</th>
          <th scope="col" className="px-3 py-2 font-medium">Verified</th>
        </tr>
      </thead>
      <tbody>
        {rows.map(row => (
          <Fragment key={row.key}>
            <tr className="text-right border-t border-line">
              <th scope="row" className="p-0 font-medium text-left">
                <button
                  type="button"
                  aria-expanded={open === row.key}
                  onClick={() => setOpen(open === row.key ? null : row.key)}
                  className="w-full min-h-[42px] px-3 py-2 flex items-center gap-2 text-left hover:bg-ink/5 break-words"
                >
                  <svg
                    aria-hidden="true" viewBox="0 0 8 8" fill="currentColor"
                    className={`w-2 h-2 shrink-0 text-soft ${open === row.key ? 'rotate-90' : ''}`}
                  >
                    <path d="M1 0l6 4-6 4z" />
                  </svg>
                  {row.path}
                </button>
              </th>
              <td className="px-3">{row.indexes.length.toLocaleString()}</td>
              <td className="px-3 whitespace-nowrap">{formatSize(row.size)}</td>
              <td className="px-3 whitespace-nowrap">
                {row.isKnown
                  ? row.indexes.length.toLocaleString()
                  : `${row.indexes.filter(i => states[i] === 'done').length.toLocaleString()} / ${row.indexes.length.toLocaleString()}`}
              </td>
            </tr>
            {open === row.key && (
              <tr>
                <td colSpan={4} className="p-0 bg-panel border-t border-line">
                  <ul className="max-h-72 overflow-y-auto divide-y divide-line">
                    {row.indexes.slice(0, MAX_LISTED).map(i => {
                      const op = plan.operations[i];
                      return (
                        <li key={i} className="px-3 py-1.5 flex items-center gap-3">
                          <Thumbnail path={op.source_path} />
                          <span className="flex-1 min-w-0 truncate" title={`${op.source_path}\n${op.dest_path}`}>
                            {getFileName(op.source_path)}
                          </span>
                          <span className="text-soft">{op.capture_date?.split('T')[0]}</span>
                          <span className={`w-20 text-right ${states[i] === 'error' ? 'text-danger' : 'text-soft'}`}>
                            {STATE_LABEL[states[i]]}
                          </span>
                        </li>
                      );
                    })}
                    {row.indexes.length > MAX_LISTED && (
                      <li className="px-3 py-2 text-soft">
                        and {(row.indexes.length - MAX_LISTED).toLocaleString()} more
                      </li>
                    )}
                  </ul>
                </td>
              </tr>
            )}
          </Fragment>
        ))}
      </tbody>
    </table>
  );
}
