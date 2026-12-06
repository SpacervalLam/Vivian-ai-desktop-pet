import React, { useEffect, useState } from 'react';
import ReactDOM from 'react-dom';
import { useTranslation } from 'react-i18next';
import { Check, ChevronDown } from 'lucide-react';
import { useSpringGlider } from '../../hooks/useSpringGlider';

export const fieldStyle: React.CSSProperties = {
  marginBottom: 16,
};

export const labelStyle: React.CSSProperties = {
  display: 'block',
  fontSize: 12.5,
  fontWeight: 600,
  color: 'var(--panel-text)',
  marginBottom: 6,
  paddingLeft: 1,
};

export const inputStyle: React.CSSProperties = {
  width: '100%',
  padding: '8px 12px',
  border: '1px solid var(--panel-border)',
  borderRadius: 10,
  background: 'var(--panel-input-bg)',
  color: 'var(--panel-text)',
  fontSize: 13,
  fontFamily: 'inherit',
  outline: 'none',
  boxSizing: 'border-box',
  transition: 'border-color 0.14s ease, box-shadow 0.14s ease, background-color 0.14s ease',
};

export const selectStyle: React.CSSProperties = {
  ...inputStyle,
  appearance: 'none',
  cursor: 'pointer',
  paddingRight: 34,
};

export const sectionTitleStyle: React.CSSProperties = {
  fontSize: 14,
  fontWeight: 700,
  color: 'var(--panel-text)',
  marginBottom: 16,
  paddingBottom: 10,
  paddingLeft: 10,
  borderLeft: '3px solid var(--panel-accent)',
  borderBottom: '1px solid var(--panel-border-light)',
  letterSpacing: 0.2,
};

export const TextField: React.FC<{
  label: string;
  value: string;
  onChange: (v: string) => void;
  placeholder?: string;
  type?: 'text' | 'password' | 'number';
  disabled?: boolean;
  list?: string;
  style?: React.CSSProperties;
  help?: string;
}> = ({ label, value, onChange, placeholder, type = 'text', disabled = false, list, style, help }) => (
  <div className="settings-field" style={{ ...fieldStyle, ...style }}>
    <label style={{ ...labelStyle, ...(disabled ? { opacity: 0.5 } : {}) }}>{label}</label>
    <input
      type={type}
      aria-label={label}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      placeholder={placeholder}
      disabled={disabled}
      list={list}
      style={{
        ...inputStyle,
        ...(disabled
          ? {
              cursor: 'not-allowed',
              opacity: 0.5,
            }
          : {}),
      }}
    />
    {help && (
      <div style={{ fontSize: 11.5, color: 'var(--panel-text-tertiary)', marginTop: 6, lineHeight: 1.55 }}>
        {help}
      </div>
    )}
  </div>
);

/// 带浏览按钮的文本输入框：输入框与按钮在同一行水平对齐
export const BrowseTextField: React.FC<{
  label: string;
  value: string;
  onChange: (v: string) => void;
  placeholder?: string;
  onBrowse: () => void;
  browseLabel: string;
  disabled?: boolean;
  list?: string;
}> = ({ label, value, onChange, placeholder, onBrowse, browseLabel, disabled = false, list }) => (
  <div className="settings-field" style={fieldStyle}>
    <label style={{ ...labelStyle, ...(disabled ? { opacity: 0.5 } : {}) }}>{label}</label>
    <div style={{ display: 'flex', gap: 8, alignItems: 'stretch' }}>
      <input
        type="text"
        aria-label={label}
        list={list}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        disabled={disabled}
        style={{
          ...inputStyle,
          flex: 1,
          minWidth: 0,
          ...(disabled ? { cursor: 'not-allowed', opacity: 0.5 } : {}),
        }}
      />
      <button
        type="button"
        className="settings-browse-btn"
        onClick={onBrowse}
        disabled={disabled}
      >
        {browseLabel}
      </button>
    </div>
  </div>
);

/// 分组小标题（GPT-SoVITS / 路由面板内部使用）
export const subsectionTitleStyle: React.CSSProperties = {
  marginTop: 22,
  marginBottom: 10,
  fontSize: 11,
  color: 'var(--panel-text-tertiary)',
  fontWeight: 700,
  letterSpacing: 0.6,
  textTransform: 'uppercase',
};

export const SelectField: React.FC<{
  label: string;
  value: string;
  onChange: (v: string) => void;
  options: { value: string; label: string; disabled?: boolean }[];
  labelExtra?: React.ReactNode;
}> = ({ label, value, onChange, options, labelExtra }) => {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const selectRef = React.useRef<HTMLDivElement>(null);
  const dropdownRef = React.useRef<HTMLDivElement>(null);
  const buttonRef = React.useRef<HTMLButtonElement>(null);
  const [dropdownPos, setDropdownPos] = React.useState<{ top: number; left: number; width: number; upward: boolean } | null>(null);

  const updateDropdownPosition = React.useCallback(() => {
    if (buttonRef.current) {
      const rect = buttonRef.current.getBoundingClientRect();
      const dropdownHeight = Math.min(options.length * 38 + 12, 224);
      const spaceBelow = window.innerHeight - rect.bottom;
      const upward = spaceBelow < dropdownHeight + 8 && rect.top > dropdownHeight + 8;
      setDropdownPos({
        top: upward ? rect.top - dropdownHeight - 6 : rect.bottom + 6,
        left: rect.left,
        width: rect.width,
        upward,
      });
    }
  }, [options.length]);

  useEffect(() => {
    const handleClickOutside = (e: MouseEvent) => {
      const target = e.target as Node;
      if (
        (selectRef.current && selectRef.current.contains(target)) ||
        (dropdownRef.current && dropdownRef.current.contains(target))
      ) {
        return;
      }
      setOpen(false);
    };
    if (open) {
      document.addEventListener('mousedown', handleClickOutside);
      updateDropdownPosition();
      window.addEventListener('scroll', updateDropdownPosition, true);
      window.addEventListener('resize', updateDropdownPosition);
    }
    return () => {
      document.removeEventListener('mousedown', handleClickOutside);
      window.removeEventListener('scroll', updateDropdownPosition, true);
      window.removeEventListener('resize', updateDropdownPosition);
    };
  }, [open, updateDropdownPosition]);

  const selectedOption = options.find((o) => o.value === value);

  return (
    <div className="settings-field" style={fieldStyle} ref={selectRef}>
      <div style={{ ...labelStyle, display: 'flex', alignItems: 'center', gap: 6 }}>
        <span>{label}</span>
        {labelExtra}
      </div>
      <div>
        <button
          ref={buttonRef}
          type="button"
          className="settings-select-trigger"
          aria-label={`${label}: ${selectedOption?.label ?? t('common.please_select')}`}
          aria-expanded={open}
          onClick={() => setOpen(!open)}
          onKeyDown={(event) => {
            if (event.key === 'Escape') setOpen(false);
          }}
        >
          <span
            style={{
              color: selectedOption ? 'var(--panel-text)' : 'var(--panel-text-tertiary)',
              overflow: 'hidden',
              textOverflow: 'ellipsis',
              whiteSpace: 'nowrap',
            }}
          >
            {selectedOption ? selectedOption.label : t('common.please_select')}
          </span>
          <ChevronDown size={15} strokeWidth={2} className="settings-select-chevron" aria-hidden="true" />
        </button>
        {open && dropdownPos && ReactDOM.createPortal(
          <div
            ref={dropdownRef}
            className="settings-select-menu"
            data-placement={dropdownPos.upward ? 'top' : 'bottom'}
            style={{
              top: dropdownPos.top,
              left: dropdownPos.left,
              width: dropdownPos.width,
            }}
          >
            {options.map((o) => {
              const selected = o.value === value;
              return (
                <button
                  key={o.value}
                  type="button"
                  disabled={o.disabled}
                  className={`settings-select-option${selected ? ' is-selected' : ''}`}
                  onClick={() => {
                    if (o.disabled) return;
                    onChange(o.value);
                    setOpen(false);
                  }}
                >
                  <span>
                    {o.label}
                    {o.disabled && (
                      <span style={{ marginLeft: 6, fontSize: 11, color: 'var(--panel-text-tertiary)' }}>
                        {t('common.coming_soon')}
                      </span>
                    )}
                  </span>
                  {selected && <Check size={14} strokeWidth={2.4} className="settings-select-check" style={{ flexShrink: 0, color: 'var(--panel-accent)' }} aria-hidden="true" />}
                </button>
              );
            })}
          </div>,
          document.body
        )}
      </div>
    </div>
  );
};

export const NumberField: React.FC<{
  label: string;
  value: number;
  onChange: (v: number) => void;
  min?: number;
  max?: number;
  step?: number;
  help?: string;
}> = ({ label, value, onChange, min, max, step, help }) => (
  <div className="settings-field" style={fieldStyle}>
    <div style={{ display: 'flex', flexDirection: 'column', gap: 2, marginBottom: 6 }}>
      <label style={{ ...labelStyle, marginBottom: 0 }}>{label}</label>
      {help && (
        <span style={{ fontSize: 11.5, color: 'var(--panel-text-tertiary)', lineHeight: 1.5 }}>
          {help}
        </span>
      )}
    </div>
    <input
      type="number"
      aria-label={label}
      value={value}
      onChange={(e) => onChange(Number(e.target.value))}
      min={min}
      max={max}
      step={step}
      style={inputStyle}
    />
  </div>
);

export const SliderField: React.FC<{
  label: string;
  value: number;
  onChange: (v: number) => void;
  min: number;
  max: number;
  step: number;
  format?: (v: number) => string;
  help?: string;
}> = ({ label, value, onChange, min, max, step, format, help }) => {
  const progress = max > min ? Math.min(100, Math.max(0, ((value - min) / (max - min)) * 100)) : 0;
  return (
    <div className="settings-field" style={fieldStyle}>
      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12, marginBottom: 8 }}>
        <div style={{ display: 'flex', flexDirection: 'column', gap: 2, flex: 1, minWidth: 0 }}>
          <label style={{ ...labelStyle, marginBottom: 0 }}>{label}</label>
          {help && (
            <span style={{ fontSize: 11.5, color: 'var(--panel-text-tertiary)', lineHeight: 1.5 }}>
              {help}
            </span>
          )}
        </div>
        <span className="settings-slider-value">
          {format ? format(value) : value}
        </span>
      </div>
      <input
        type="range"
        className="settings-range"
        aria-label={label}
        value={value}
        onChange={(e) => onChange(Number(e.target.value))}
        min={min}
        max={max}
        step={step}
        style={{ '--range-progress': `${progress}%` } as React.CSSProperties}
      />
    </div>
  );
};

export const ToggleField: React.FC<{
  label: string;
  value: boolean;
  onChange: (v: boolean) => void;
  help?: string;
}> = ({ label, value, onChange, help }) => (
  <div
    className="settings-field settings-toggle-field"
    style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}
  >
    <div style={{ display: 'flex', flexDirection: 'column', gap: 3, flex: 1, minWidth: 0 }}>
      <label style={{ ...labelStyle, marginBottom: 0, paddingLeft: 0 }}>{label}</label>
      {help && (
        <span style={{ fontSize: 11.5, color: 'var(--panel-text-tertiary)', lineHeight: 1.5 }}>
          {help}
        </span>
      )}
    </div>
    <button
      type="button"
      role="switch"
      className="settings-toggle-switch"
      aria-checked={value}
      aria-label={label}
      onClick={() => onChange(!value)}
    >
      <span className="settings-toggle-thumb" />
    </button>
  </div>
);

export const SegmentedControl = <T extends string>({
  value,
  options,
  onChange,
  fullWidth = false,
  ariaLabel,
  style,
}: {
  value: T;
  options: Array<{ value: T; label: React.ReactNode }>;
  onChange: (next: T) => void;
  fullWidth?: boolean;
  ariaLabel?: string;
  style?: React.CSSProperties;
}) => {
  const { containerRef, gliderRef } = useSpringGlider<HTMLDivElement>(value, {
    axis: 'horizontal',
    activeSelector: '.settings-segmented-btn[aria-pressed="true"]',
    layoutSignature: options.length,
  });
  return (
    <div
      ref={containerRef}
      role="group"
      aria-label={ariaLabel}
      className={`settings-segmented has-spring-glider${fullWidth ? ' is-full' : ''}`}
      style={style}
    >
      <span ref={gliderRef} className="settings-segmented-glider" aria-hidden="true" />
      {options.map((opt) => {
        const active = opt.value === value;
        return (
          <button
            key={opt.value}
            type="button"
            className="settings-segmented-btn"
            aria-pressed={active}
            onClick={() => onChange(opt.value)}
          >
            {opt.label}
          </button>
        );
      })}
    </div>
  );
};
