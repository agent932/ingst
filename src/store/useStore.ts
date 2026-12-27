import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { initialStates, withOperation, type FileState } from '../utils/ledger';
import type {
  DestInfo, FileEvent, IngestPlan, IngestResult, Operation, PlanProgress, ProgressEvent, Settings, Source, Theme,
} from '../types';

/** How often buffered per-file events reach the screen. */
const FLUSH_MS = 100;
/** Window the transfer speed is averaged over. */
const SPEED_WINDOW_MS = 5000;

interface StoreState {
  sources: Source[];
  destination: string;
  destInfo: DestInfo | null;
  operation: Operation;
  skipDuplicates: boolean;
  theme: Theme;
  /**
   * `YYYY-MM-DD` to file everything under, or null to trust the files.
   *
   * Held as the resolved date rather than a flag so the plan and the transfer
   * cannot disagree about which day "today" was: an ingest running across
   * midnight would otherwise split itself over two folders.
   */
  forceDate: string | null;
  includeUnrecognised: boolean;

  plan: IngestPlan | null;
  isPlanning: boolean;
  planProgress: PlanProgress | null;
  /** One state per entry in `plan.operations`. */
  fileStates: FileState[];

  phase: 'ready' | 'running' | 'finished';
  isPaused: boolean;
  isStopping: boolean;
  progress: ProgressEvent | null;
  bytesPerSecond: number;
  result: IngestResult | null;
  error: string | null;

  loadSettings: () => Promise<void>;
  setTheme: (theme: Theme) => void;
  setSkipDuplicates: (skip: boolean) => void;
  setOperation: (operation: Operation) => void;
  setDestination: (path: string) => void;
  addSource: (source: Source) => void;
  removeSource: (path: string) => void;
  setForceDate: (date: string | null) => void;
  setIncludeUnrecognised: (include: boolean) => void;
  replan: () => Promise<void>;
  start: () => Promise<void>;
  togglePause: () => Promise<void>;
  cancel: () => Promise<void>;
  nextCard: () => void;
}

const noRun = {
  phase: 'ready' as const,
  isPaused: false,
  isStopping: false,
  progress: null,
  bytesPerSecond: 0,
  result: null,
  error: null,
};

export const useStore = create<StoreState>((set, get) => {
  // Every change to the inputs plans again. Only the latest answer counts: a
  // slow scan finishing late must not replace the plan for newer choices.
  // Counted from the clock so that numbers keep rising if the window reloads.
  let planRequest = Date.now();

  const saveSettings = async () => {
    const { destination, operation, skipDuplicates, theme } = get();
    const settings: Settings = {
      last_destination: destination || null,
      default_operation: operation,
      skip_duplicates_default: skipDuplicates,
      theme,
    };
    try {
      await invoke('save_settings', { settings });
    } catch (e) {
      console.error('Failed to save settings:', e);
    }
  };

  const options = () => {
    const { operation, skipDuplicates, destination, forceDate, includeUnrecognised } = get();
    return {
      operation,
      skip_duplicates: skipDuplicates,
      dest_root: destination,
      force_date: forceDate,
      include_unrecognised: includeUnrecognised,
    };
  };

  /** Apply a change to the inputs, unless files are already moving. */
  const change = (update: Partial<StoreState>) => {
    if (get().phase === 'running') return;
    set(update);
    void get().replan();
  };

  return {
    sources: [],
    destination: '',
    destInfo: null,
    operation: 'copy',
    skipDuplicates: true,
    theme: 'system',
    forceDate: null,
    includeUnrecognised: false,
    plan: null,
    isPlanning: false,
    planProgress: null,
    fileStates: [],
    ...noRun,

    loadSettings: async () => {
      try {
        const settings = await invoke<Settings>('get_settings');
        change({
          theme: settings.theme as Theme,
          destination: settings.last_destination || '',
          operation: settings.default_operation as Operation,
          skipDuplicates: settings.skip_duplicates_default,
        });
      } catch (e) {
        console.error('Failed to load settings:', e);
      }
    },

    setTheme: theme => {
      set({ theme });
      void saveSettings();
    },
    setSkipDuplicates: skipDuplicates => {
      change({ skipDuplicates });
      void saveSettings();
    },
    setOperation: operation => {
      const { plan, phase, isPlanning } = get();
      if (phase === 'ready' && (plan || isPlanning)) {
        // Checking a card can take as long as copying it, so do not start over.
        set({ operation, plan: plan && withOperation(plan, operation) });
      } else {
        change({ operation });
      }
      void saveSettings();
    },
    setDestination: destination => {
      change({ destination });
      void saveSettings();
    },
    addSource: source => {
      const { sources } = get();
      if (!sources.some(s => s.path === source.path)) change({ sources: [...sources, source] });
    },
    removeSource: path => change({ sources: get().sources.filter(s => s.path !== path) }),
    setForceDate: forceDate => change({ forceDate }),
    setIncludeUnrecognised: includeUnrecognised => change({ includeUnrecognised }),

    replan: async () => {
      const request = ++planRequest;
      const { sources, destination } = get();
      const isCurrent = () => request === planRequest;
      set({ plan: null, fileStates: [], destInfo: null, isPlanning: false, planProgress: null, ...noRun });

      let stopListening: (() => void) | undefined;

      try {
        // Otherwise the replaced check keeps reading the card alongside this one.
        await invoke('stop_older_plans', { request });
        if (!destination || !isCurrent()) return;
        const destInfo = await invoke<DestInfo>('get_dest_info', { path: destination });
        if (!isCurrent()) return;
        set({ destInfo });

        if (sources.length === 0) return;
        set({ isPlanning: true });
        stopListening = await listen<PlanProgress>('plan-progress', e => {
          if (isCurrent()) set({ planProgress: e.payload });
        });
        if (!isCurrent()) return;
        const plan = await invoke<IngestPlan>('build_ingest_plan', {
          sources: sources.map(({ path, label }) => ({ path, label, exclusions: [] })),
          options: options(),
          request,
        });
        // Copy or Move may have been switched while the card was being checked.
        if (isCurrent()) set({ plan: withOperation(plan, get().operation), fileStates: initialStates(plan), isPlanning: false });
      } catch (e) {
        if (isCurrent()) set({ error: String(e), isPlanning: false });
      } finally {
        stopListening?.();
      }
    },

    start: async () => {
      const { plan, phase } = get();
      if (!plan || phase !== 'ready' || plan.total_files === 0) return;
      set({ ...noRun, phase: 'running' });

      let pending: FileEvent[] = [];
      let latest: ProgressEvent | null = null;
      let samples: { at: number; bytes: number }[] = [];

      const flush = () => {
        const update: Partial<StoreState> = {};
        if (pending.length > 0) {
          const fileStates = get().fileStates.slice();
          for (const { index, status } of pending) fileStates[index] = status;
          pending = [];
          update.fileStates = fileStates;
        }
        if (latest) {
          const at = Date.now();
          samples = [...samples.filter(s => at - s.at < SPEED_WINDOW_MS), { at, bytes: latest.bytes_copied }];
          const first = samples[0];
          update.bytesPerSecond =
            at > first.at ? Math.max(0, ((latest.bytes_copied - first.bytes) / (at - first.at)) * 1000) : 0;
          update.progress = latest;
          latest = null;
        }
        if (Object.keys(update).length > 0) set(update);
      };

      const stopListening: (() => void)[] = [];
      const timer = setInterval(flush, FLUSH_MS);
      try {
        // Listening first, so the opening events are not missed.
        stopListening.push(await listen<FileEvent>('ingest-file', e => pending.push(e.payload)));
        stopListening.push(await listen<ProgressEvent>('ingest-progress', e => { latest = e.payload; }));

        const result = await invoke<IngestResult>('execute_ingest', { plan, options: options() });
        // Events travel separately from the answer and can trail it slightly.
        await new Promise(resolve => setTimeout(resolve, FLUSH_MS));
        flush();
        // The result is the authority. A clean run finished every file, and in
        // any other, whatever was not reported done is not claimed to be.
        const isClean = result.error_count === 0 && !result.cancelled;
        const fileStates = get().fileStates.map((s): FileState =>
          s === 'waiting' || s === 'copying' ? (isClean ? 'done' : 'waiting') : s);
        set({ fileStates, result, phase: 'finished', isPaused: false, isStopping: false });
      } catch (e) {
        flush();
        set({ error: `The ingest stopped: ${e}`, phase: 'finished', isPaused: false, isStopping: false });
      } finally {
        clearInterval(timer);
        stopListening.forEach(stop => stop());
      }
    },

    togglePause: async () => {
      const { isPaused } = get();
      await invoke(isPaused ? 'resume_ingest' : 'pause_ingest');
      set({ isPaused: !isPaused });
    },

    cancel: async () => {
      set({ isStopping: true });
      await invoke('cancel_ingest');
    },

    nextCard: () => change({
      sources: [],
      // These correct one specific card and must never carry over silently.
      forceDate: null,
      includeUnrecognised: false,
    }),
  };
});
