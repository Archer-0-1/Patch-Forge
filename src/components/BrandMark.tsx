import React from "react";

export function BrandMark({ className = "w-8 h-8" }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 64 64"
      fill="none"
      xmlns="http://www.w3.org/2000/svg"
      className={className}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id="pf-bg" x1="32" y1="3" x2="32" y2="61" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#161e2a" />
          <stop offset="100%" stopColor="#0b0f16" />
        </linearGradient>
        <linearGradient id="pf-bar" x1="12" y1="32" x2="52" y2="32" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#265070" />
          <stop offset="100%" stopColor="#38bdf8" />
        </linearGradient>
        <linearGradient id="pf-bolt" x1="32" y1="10" x2="32" y2="54" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#6ee7b7" />
          <stop offset="50%" stopColor="#34d399" />
          <stop offset="100%" stopColor="#059669" />
        </linearGradient>
      </defs>
      <rect x="3" y="3" width="58" height="58" rx="14" fill="url(#pf-bg)" stroke="#3e4c5e" strokeWidth="1.5" />
      <rect x="11" y="17" width="38" height="6" rx="3" fill="url(#pf-bar)" opacity="0.9" />
      <rect x="15" y="29" width="38" height="6" rx="3" fill="url(#pf-bar)" />
      <rect x="11" y="41" width="36" height="6" rx="3" fill="url(#pf-bar)" opacity="0.9" />
      <path
        d="M35.5 10.5L20 33.5H30.8L26.5 53.5L44.8 29.2H33.4L35.5 10.5Z"
        fill="#0b0f16"
        stroke="#0b0f16"
        strokeWidth="3.5"
        strokeLinejoin="round"
      />
      <path
        d="M35.5 10.5L20 33.5H30.8L26.5 53.5L44.8 29.2H33.4L35.5 10.5Z"
        fill="url(#pf-bolt)"
        stroke="#d1fae5"
        strokeWidth="0.8"
        strokeLinejoin="round"
      />
    </svg>
  );
}
