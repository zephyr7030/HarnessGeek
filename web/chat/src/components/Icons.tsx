// Material Icons (outlined), the same set the App's Compose screens use (ui.md §1). Each path is
// the one in androidx.compose.material:material-icons 1.7.8, Apache-2.0.

function MaterialIcon({ d, size }: { d: string; size: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
      <path d={d} />
    </svg>
  );
}

export function CopyIcon({ size = 18 }: { size?: number }) {
  return <MaterialIcon size={size} d="M16 1L4 1c-1.1 0 -2 0.9 -2 2v14h2L4 3h12L16 1ZM19 5L8 5c-1.1 0 -2 0.9 -2 2v14c0 1.1 0.9 2 2 2h11c1.1 0 2 -0.9 2 -2L21 7c0 -1.1 -0.9 -2 -2 -2ZM19 21L8 21L8 7h11v14Z" />;
}

export function CheckIcon({ size = 18 }: { size?: number }) {
  return <MaterialIcon size={size} d="M9 16.17L4.83 12l-1.42 1.41L9 19L21 7l-1.41 -1.41L9 16.17Z" />;
}

export function RefreshIcon({ size = 18 }: { size?: number }) {
  return <MaterialIcon size={size} d="M17.65 6.35C16.2 4.9 14.21 4 12 4c-4.42 0 -7.99 3.58 -7.99 8s3.57 8 7.99 8c3.73 0 6.84 -2.55 7.73 -6h-2.08c-0.82 2.33 -3.04 4 -5.65 4c-3.31 0 -6 -2.69 -6 -6s2.69 -6 6 -6c1.66 0 3.14 0.69 4.22 1.78L13 11h7V4l-2.35 2.35Z" />;
}

export function ShareIcon({ size = 18 }: { size?: number }) {
  return <MaterialIcon size={size} d="M18 16.08c-0.76 0 -1.44 0.3 -1.96 0.77L8.91 12.7c0.05 -0.23 0.09 -0.46 0.09 -0.7s-0.04 -0.47 -0.09 -0.7l7.05 -4.11c0.54 0.5 1.25 0.81 2.04 0.81c1.66 0 3 -1.34 3 -3s-1.34 -3 -3 -3s-3 1.34 -3 3c0 0.24 0.04 0.47 0.09 0.7L8.04 9.81C7.5 9.31 6.79 9 6 9c-1.66 0 -3 1.34 -3 3s1.34 3 3 3c0.79 0 1.5 -0.31 2.04 -0.81l7.12 4.16c-0.05 0.21 -0.08 0.43 -0.08 0.65c0 1.61 1.31 2.92 2.92 2.92s2.92 -1.31 2.92 -2.92c0 -1.61 -1.31 -2.92 -2.92 -2.92ZM18 4c0.55 0 1 0.45 1 1s-0.45 1 -1 1s-1 -0.45 -1 -1s0.45 -1 1 -1ZM6 13c-0.55 0 -1 -0.45 -1 -1s0.45 -1 1 -1s1 0.45 1 1s-0.45 1 -1 1ZM18 20.02c-0.55 0 -1 -0.45 -1 -1s0.45 -1 1 -1s1 0.45 1 1s-0.45 1 -1 1Z" />;
}

export function ArrowDownwardIcon({ size = 18 }: { size?: number }) {
  return <MaterialIcon size={size} d="M20 12l-1.41 -1.41L13 16.17V4h-2v12.17l-5.58 -5.59L4 12l8 8l8 -8Z" />;
}

export function ExpandMoreIcon({ size = 18 }: { size?: number }) {
  return <MaterialIcon size={size} d="M16.59 8.59L12 13.17L7.41 8.59L6 10l6 6l6 -6l-1.41 -1.41Z" />;
}

export function ChevronRightIcon({ size = 18 }: { size?: number }) {
  return <MaterialIcon size={size} d="M10 6L8.59 7.41L13.17 12l-4.58 4.59L10 18l6 -6l-6 -6Z" />;
}

export function CloseIcon({ size = 18 }: { size?: number }) {
  return <MaterialIcon size={size} d="M19 6.41L17.59 5L12 10.59L6.41 5L5 6.41L10.59 12L5 17.59L6.41 19L12 13.41L17.59 19L19 17.59L13.41 12L19 6.41Z" />;
}

export function BlockIcon({ size = 18 }: { size?: number }) {
  return <MaterialIcon size={size} d="M12 2C6.48 2 2 6.48 2 12s4.48 10 10 10s10 -4.48 10 -10S17.52 2 12 2ZM4 12c0 -4.42 3.58 -8 8 -8c1.85 0 3.55 0.63 4.9 1.69L5.69 16.9C4.63 15.55 4 13.85 4 12ZM12 20c-1.85 0 -3.55 -0.63 -4.9 -1.69L18.31 7.1C19.37 8.45 20 10.15 20 12c0 4.42 -3.58 8 -8 8Z" />;
}

export function CheckBoxIcon({ size = 18 }: { size?: number }) {
  return <MaterialIcon size={size} d="M19 3L5 3c-1.1 0 -2 0.9 -2 2v14c0 1.1 0.9 2 2 2h14c1.1 0 2 -0.9 2 -2L21 5c0 -1.1 -0.9 -2 -2 -2ZM19 19L5 19L5 5h14v14ZM17.99 9l-1.41 -1.42l-6.59 6.59l-2.58 -2.57l-1.42 1.41l4 3.99Z" />;
}

export function CheckBoxBlankIcon({ size = 18 }: { size?: number }) {
  return <MaterialIcon size={size} d="M19 5v14H5V5h14m0 -2H5c-1.1 0 -2 0.9 -2 2v14c0 1.1 0.9 2 2 2h14c1.1 0 2 -0.9 2 -2V5c0 -1.1 -0.9 -2 -2 -2Z" />;
}
