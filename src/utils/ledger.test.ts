import { describe, expect, it } from 'vitest';
import type { IngestPlan, IngestResult, LeftOutFile, Source } from '../types';
import { buildCells, buildLedger, findDateOutliers, groupByFolder, initialStates, judge, withOperation, type FileState } from './ledger';

const card: Source = { path: '/Volumes/CARD', label: 'CARD', isVolume: true };
const library = '/Volumes/Studio/Media';

function plan(actions: string[], leftOut: LeftOutFile['reason'][] = []): IngestPlan {
  return {
    operations: actions.map((action, i) => ({
      source_path: `/Volumes/CARD/${i}.mp4`,
      dest_path: `${library}/2026/12/Cam/${i}.mp4`,
      action,
      size: 10,
      device_name: 'Cam',
      is_sidecar: false,
    })),
    total_files: actions.filter(a => a !== 'skip').length,
    total_size: 0,
    duplicate_count: 0,
    left_out: leftOut.map((reason, i) => ({ path: `/Volumes/CARD/x${i}`, size: 1, reason })),
  };
}

const finished = (over: Partial<IngestResult> = {}): IngestResult => ({
  success_count: 1, skipped_count: 0, error_count: 0, errors: [], log_path: '', log_warning: null,
  cancelled: false, remaining_count: 0, ...over,
});

const verdict = (
  p: IngestPlan,
  states: FileState[] = initialStates(p),
  { sources = [card], dest = library, result = null as IngestResult | null } = {},
) => judge(buildLedger(p, states), sources, dest, result);

describe('judge', () => {
  it('is safe only once every file is accounted for', () => {
    const p = plan(['copy', 'skip']);
    expect(verdict(p).tone).toBe('pending');
    expect(verdict(p, ['copying', 'known']).tone).toBe('pending');
    expect(verdict(p, ['done', 'known'], { result: finished() }))
      .toMatchObject({ tone: 'safe', title: 'Safe to format' });
  });

  it('is safe without copying when the library already has everything', () => {
    expect(verdict(plan(['skip', 'skip'])).title).toBe('Safe to format');
  });

  it.each(['unrecognised', 'unreadable'] as const)('is not safe with %s files left', reason => {
    expect(verdict(plan(['copy'], [reason]), ['done'], { result: finished() }).tone).not.toBe('safe');
  });

  it('is safe with camera previews left, and says so', () => {
    const v = verdict(plan(['copy'], ['preview']), ['done'], { result: finished() });
    expect(v.tone).toBe('safe');
    expect(v.detail).toContain('1 camera preview left behind');
  });

  it('believes the result over a missed progress event', () => {
    const p = plan(['copy', 'copy']);
    expect(verdict(p, ['done', 'done'], { result: finished({ error_count: 1 }) }).tone).toBe('problem');
    expect(verdict(p, ['done', 'done'], { result: finished({ cancelled: true }) }).tone).toBe('pending');
  });

  it('never suggests formatting for a folder, or for a card holding the library', () => {
    const p = plan(['skip']);
    const folder = { ...card, path: '/Volumes/CARD/DCIM', isVolume: false };
    expect(verdict(p, undefined, { sources: [folder] }).title).toBe('Everything is in your library');
    expect(verdict(p, undefined, { sources: [card, folder] }).title).not.toContain('format');
    expect(verdict(p, undefined, { dest: '/Volumes/CARD/Library' }).title).not.toContain('format');
    expect(verdict(p, undefined, { dest: '/Volumes/CARD 2/Library' }).title).toBe('Safe to format');
    expect(verdict(p, undefined, { sources: [{ ...card, path: 'E:\\' }], dest: 'e:\\Lib' }).title)
      .not.toContain('format');
  });

  it('is not safe when nothing was found', () => {
    expect(verdict(plan([])).tone).toBe('pending');
    expect(verdict(plan([], ['preview'])).tone).toBe('pending');
  });
});

describe('groupByFolder', () => {
  it('groups transfers, and reads Windows paths', () => {
    const p = plan(['copy', 'skip', 'copy']);
    expect(groupByFolder(p, library + '/')).toEqual([{ path: '2026/12/Cam', indexes: [0, 2], size: 20 }]);
    p.operations = [{ ...p.operations[0], dest_path: 'D:\\Media\\2026\\12\\Cam\\0.mp4' }];
    expect(groupByFolder(p, 'D:\\Media')[0].path).toBe('2026/12/Cam');
  });
});

describe('buildCells', () => {
  it('lets a failure show through a square shared by many files', () => {
    const p = plan(Array(1000).fill('copy'));
    const states = initialStates(p).map((_, i): FileState => (i === 501 ? 'error' : 'done'));
    const { cells, perCell } = buildCells(p, states, 100);
    expect(perCell).toBe(10);
    expect(cells).toHaveLength(100);
    expect(cells[50]).toBe('error');
    expect(cells.filter(c => c === 'done')).toHaveLength(99);
  });
});

describe('findDateOutliers', () => {
  it('flags only files well away from today', () => {
    const p = plan(['copy', 'copy', 'skip']);
    const now = Date.parse('2026-12-27T12:00:00');
    p.operations[0].capture_date = '2026-12-20T10:00:00';
    p.operations[2].capture_date = '2016-01-01T00:00:00';
    expect(findDateOutliers(p, now)).toBeNull();
    p.operations[1].capture_date = '2016-01-01T00:00:00';
    expect(findDateOutliers(p, now)).toMatchObject({ count: 1, all: false, future: false });
  });
});

describe('withOperation', () => {
  it('switches the clips but never moves a sidecar or a duplicate', () => {
    const p = plan(['copy', 'copy', 'skip']);
    p.operations[1].is_sidecar = true;
    expect(withOperation(p, 'move').operations.map(o => o.action)).toEqual(['move', 'copy', 'skip']);
    expect(withOperation(withOperation(p, 'move'), 'copy')).toEqual(p);
  });
});
