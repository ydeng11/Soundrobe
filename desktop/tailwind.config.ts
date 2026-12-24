import type { Config } from "tailwindcss";

export default {
  content: { relative: true, files: ["./index.html", "./src/**/*.{ts,tsx}"] },
  darkMode: "class",
  theme: {
    extend: {
      fontFamily: {
        // The Tailwind 3 default stack; Tailwind 4 changed it.
        sans: [
          "ui-sans-serif",
          "system-ui",
          "sans-serif",
          '"Apple Color Emoji"',
          '"Segoe UI Emoji"',
          '"Segoe UI Symbol"',
          '"Noto Color Emoji"',
        ],
      },
      // Tailwind 4 makes these line heights a ratio, which children with a smaller font inherit.
      fontSize: {
        xs: ["0.75rem", { lineHeight: "1rem" }],
        sm: ["0.875rem", { lineHeight: "1.25rem" }],
      },
      borderRadius: { full: "9999px" },
      // Without the outline colour that Tailwind 4 adds, so focus rings still appear at once.
      transitionProperty: {
        colors: "color, background-color, border-color, text-decoration-color, fill, stroke",
      },
      colors: {
        surface: {
          DEFAULT: "#ffffff",
          alt: "#f5f5f7",
          card: "#ffffff",
          hover: "#ebebed",
        },
        sidebar: {
          DEFAULT: "rgba(255, 255, 255, 0.72)",
          hover: "rgba(0, 0, 0, 0.05)",
          active: "rgba(0, 122, 255, 0.12)",
          border: "rgba(0, 0, 0, 0.08)",
        },
        accent: {
          DEFAULT: "#007aff",
          light: "#4da6ff",
          dim: "#0062cc",
        },
        text: {
          primary: "#1d1d1f",
          secondary: "#6e6e73",
          muted: "#aeaeb2",
        },
        border: {
          DEFAULT: "#d2d2d7",
          light: "#e5e5ea",
        },
        table: {
          row: "#ffffff",
          alt: "#f9f9fb",
          selected: "rgba(0, 122, 255, 0.12)",
          selectedBorder: "rgba(0, 122, 255, 0.3)",
          // Tailwind 3 replaced the alpha of `selected` for /60 and /40; Tailwind 4 multiplies it.
          selectedMulti: "rgba(0, 122, 255, 0.6)",
          selectedHover: "rgba(0, 122, 255, 0.4)",
        },
        // The Tailwind 3 values of the palette shades in use. Tailwind 4 redefined the shades
        // in oklch() and mixes the opacity of its own black and white in oklab().
        black: "#000",
        white: "#fff",
        gray: { 50: "#f9fafb", 100: "#f3f4f6" },
        red: {
          50: "#fef2f2",
          200: "#fecaca",
          400: "#f87171",
          500: "#ef4444",
          600: "#dc2626",
          700: "#b91c1c",
        },
        amber: {
          50: "#fffbeb",
          200: "#fde68a",
          400: "#fbbf24",
          500: "#f59e0b",
          600: "#d97706",
          700: "#b45309",
          800: "#92400e",
        },
        green: { 50: "#f0fdf4", 200: "#bbf7d0", 500: "#22c55e", 600: "#16a34a", 700: "#15803d" },
        blue: { 50: "#eff6ff", 200: "#bfdbfe", 700: "#1d4ed8" },
      },
    },
  },
  plugins: [],
} satisfies Config;
