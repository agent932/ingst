/** A row of mutually exclusive choices, all visible at once. */
export default function Segmented<T extends string>({ label, options, value, onChange, disabled }: {
  label: string;
  options: { value: T; label: string }[];
  value: T;
  onChange: (value: T) => void;
  disabled?: boolean;
}) {
  return (
    <div role="group" aria-label={label} className="flex border border-edge">
      {options.map(option => (
        <button
          key={option.value}
          type="button"
          aria-pressed={option.value === value}
          disabled={disabled}
          onClick={() => option.value !== value && onChange(option.value)}
          className={`min-h-[38px] flex-1 px-4 whitespace-nowrap transition-colors disabled:opacity-50 ${
            option.value === value ? 'bg-ink text-ground' : 'text-soft hover:bg-ink/10'
          }`}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}
