import React from 'react';
import { Gift as GiftIcon, Store } from 'lucide-react';
import type { GiftKind } from '../types';

interface GiftKindToggleProps {
  value: GiftKind;
  onChange: (kind: GiftKind) => void;
}

const OPTIONS = [
  { value: 'item', label: 'Item específico', Icon: GiftIcon },
  { value: 'store', label: 'Loja', Icon: Store },
] as const;

export const GiftKindToggle: React.FC<GiftKindToggleProps> = ({ value, onChange }) => (
  <div
    role="group"
    aria-label="Tipo de presente"
    className="grid grid-cols-2 gap-1 p-1 bg-surface-low border border-border rounded-xl"
  >
    {OPTIONS.map(({ value: option, label, Icon }) => (
      <button
        key={option}
        type="button"
        aria-pressed={value === option}
        onClick={() => onChange(option)}
        className={`h-9 rounded-lg text-xs sm:text-sm font-medium flex items-center justify-center gap-2 transition-all ${
          value === option
            ? 'bg-primary text-white shadow-sm'
            : 'text-on-surface-variant hover:text-on-surface'
        }`}
      >
        <Icon className="w-4 h-4" />
        <span>{label}</span>
      </button>
    ))}
  </div>
);
