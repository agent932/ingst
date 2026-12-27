import { useEffect, useRef } from 'react';

/** A centred dialog. Escape closes it and focus stays inside, both from the browser. */
export default function Modal({ label, onClose, children }: {
  label: string;
  onClose: () => void;
  children: React.ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    if (!ref.current?.open) ref.current?.showModal();
  }, []);

  return (
    <dialog
      ref={ref}
      aria-label={label}
      onClose={onClose}
      className="w-full max-w-md p-6 bg-panel text-ink border border-edge backdrop:bg-black/60"
    >
      {children}
    </dialog>
  );
}
