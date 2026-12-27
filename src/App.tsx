import { useEffect } from 'react';
import { useStore } from './store/useStore';
import Console from './components/Console';

export default function App() {
  const theme = useStore(s => s.theme);
  const loadSettings = useStore(s => s.loadSettings);

  useEffect(() => {
    void loadSettings();
  }, [loadSettings]);

  useEffect(() => {
    const system = window.matchMedia('(prefers-color-scheme: dark)');
    const apply = () =>
      document.documentElement.classList.toggle('dark', theme === 'dark' || (theme === 'system' && system.matches));
    apply();
    system.addEventListener('change', apply);
    return () => system.removeEventListener('change', apply);
  }, [theme]);

  return <Console />;
}
