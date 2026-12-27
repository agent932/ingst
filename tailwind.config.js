/** Theme colours live in src/index.css, one set for dark and one for light. */
const token = (name) => `rgb(var(--${name}) / <alpha-value>)`;

/** @type {import('tailwindcss').Config} */
export default {
  content: [
    "./index.html",
    "./src/**/*.{js,ts,jsx,tsx}",
  ],
  darkMode: 'class',
  theme: {
    extend: {
      colors: {
        ground: token('ground'),
        panel: token('panel'),
        line: token('line'),
        edge: token('edge'),
        ink: token('ink'),
        soft: token('soft'),
        accent: { DEFAULT: token('accent'), ink: token('accent-ink') },
        warn: token('warn'),
        danger: token('danger'),
        known: token('known'),
        waiting: token('waiting'),
      },
      fontFamily: {
        sans: ['Inter', '-apple-system', 'BlinkMacSystemFont', '"Segoe UI"', 'sans-serif'],
        // The bundled variable font registers under this exact name; plain
        // "JetBrains Mono" is kept for anyone who has it installed locally.
        mono: ['"JetBrains Mono Variable"', '"JetBrains Mono"', '"SF Mono"', 'Consolas', 'monospace'],
      },
    },
  },
  plugins: [],
}
