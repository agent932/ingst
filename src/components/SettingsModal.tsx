import { useStore } from '../store/useStore';
import { version } from '../../package.json';
import Modal from './Modal';
import Segmented from './Segmented';

export default function SettingsModal({ onClose }: { onClose: () => void }) {
  const { theme, setTheme, skipDuplicates, setSkipDuplicates, phase } = useStore();

  return (
    <Modal label="Settings" onClose={onClose}>
      <h2 className="text-lg font-semibold mb-5">Settings</h2>

      <div className="space-y-5">
        <div className="space-y-2">
          <p className="font-medium">Theme</p>
          <Segmented
            label="Theme"
            value={theme}
            onChange={setTheme}
            options={[
              { value: 'dark', label: 'Dark' },
              { value: 'light', label: 'Light' },
              { value: 'system', label: 'Match system' },
            ]}
          />
        </div>

        <div className="space-y-2">
          <p className="font-medium">Files already in your library</p>
          <Segmented
            label="Files already in your library"
            value={skipDuplicates ? 'skip' : 'again'}
            onChange={value => setSkipDuplicates(value === 'skip')}
            disabled={phase === 'running'}
            options={[
              { value: 'skip', label: 'Skip them' },
              { value: 'again', label: 'Ingest again' },
            ]}
          />
          <p className="text-soft">
            A file is only skipped when its whole contents match and the library copy is still there.
          </p>
        </div>
      </div>

      <div className="mt-6 flex items-center justify-between">
        <span className="font-mono text-xs text-soft">Ingst {version}</span>
        <button type="button" onClick={onClose} className="btn">Close</button>
      </div>
    </Modal>
  );
}
