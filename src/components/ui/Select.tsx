import React from "react";
import SelectComponent from "react-select";
import CreatableSelect from "react-select/creatable";
import type {
  ActionMeta,
  Props as ReactSelectProps,
  SingleValue,
  StylesConfig,
} from "react-select";

export type SelectOption = {
  value: string;
  label: string;
  isDisabled?: boolean;
};

type BaseProps = {
  value: string | null;
  options: SelectOption[];
  placeholder?: string;
  disabled?: boolean;
  isLoading?: boolean;
  isClearable?: boolean;
  onChange: (value: string | null, action: ActionMeta<SelectOption>) => void;
  onBlur?: () => void;
  className?: string;
  formatCreateLabel?: (input: string) => string;
  noOptionsMessage?: string;
  ariaLabel?: string;
  /** Draws the control like Dropdown and Input, for a row next to them. */
  asField?: boolean;
};

type CreatableProps = {
  isCreatable: true;
  onCreateOption: (value: string) => void;
};

type NonCreatableProps = {
  isCreatable?: false;
  onCreateOption?: never;
};

export type SelectProps = BaseProps & (CreatableProps | NonCreatableProps);

const baseBackground =
  "color-mix(in srgb, var(--color-mid-gray) 10%, transparent)";
const hoverBackground =
  "color-mix(in srgb, var(--color-logo-primary) 12%, transparent)";
const focusBackground =
  "color-mix(in srgb, var(--color-logo-primary) 20%, transparent)";
const neutralBorder =
  "color-mix(in srgb, var(--color-mid-gray) 80%, transparent)";

const selectStyles: StylesConfig<SelectOption, false> = {
  control: (base, state) => ({
    ...base,
    minHeight: 40,
    borderRadius: 6,
    borderColor: state.isFocused ? "var(--color-logo-primary)" : neutralBorder,
    boxShadow: state.isFocused ? "0 0 0 1px var(--color-logo-primary)" : "none",
    backgroundColor: state.isFocused ? focusBackground : baseBackground,
    fontSize: "0.875rem",
    color: "var(--color-text)",
    transition: "all 150ms ease",
    ":hover": {
      borderColor: "var(--color-logo-primary)",
      backgroundColor: hoverBackground,
    },
  }),
  valueContainer: (base) => ({
    ...base,
    paddingInline: 10,
    paddingBlock: 6,
  }),
  input: (base) => ({
    ...base,
    color: "var(--color-text)",
  }),
  singleValue: (base) => ({
    ...base,
    color: "var(--color-text)",
  }),
  dropdownIndicator: (base, state) => ({
    ...base,
    color: state.isFocused
      ? "var(--color-logo-primary)"
      : "color-mix(in srgb, var(--color-mid-gray) 80%, transparent)",
    ":hover": {
      color: "var(--color-logo-primary)",
    },
  }),
  clearIndicator: (base) => ({
    ...base,
    color: "color-mix(in srgb, var(--color-mid-gray) 80%, transparent)",
    ":hover": {
      color: "var(--color-logo-primary)",
    },
  }),
  menu: (provided) => ({
    ...provided,
    zIndex: 30,
    backgroundColor: "var(--color-background)",
    color: "var(--color-text)",
    border:
      "1px solid color-mix(in srgb, var(--color-mid-gray) 30%, transparent)",
    boxShadow: "0 10px 30px rgba(15, 15, 15, 0.2)",
  }),
  option: (base, state) => ({
    ...base,
    backgroundColor: state.isSelected
      ? focusBackground
      : state.isFocused
        ? hoverBackground
        : "transparent",
    color: "var(--color-text)",
    cursor: state.isDisabled ? "not-allowed" : base.cursor,
    opacity: state.isDisabled ? 0.5 : 1,
  }),
  placeholder: (base) => ({
    ...base,
    color: "color-mix(in srgb, var(--color-mid-gray) 65%, transparent)",
  }),
};

const fieldStyles: StylesConfig<SelectOption, false> = {
  ...selectStyles,
  control: (base, state) => ({
    ...base,
    minHeight: 32,
    border: "none",
    borderRadius: "var(--radius-control)",
    boxShadow: state.isFocused
      ? "0 0 0 2px var(--color-logo-primary)"
      : "0 0 0 1px var(--field-ring)",
    backgroundColor: "var(--field-bg)",
    fontSize: "0.875rem",
    fontWeight: 500,
    ":hover": {
      boxShadow: `0 0 0 ${state.isFocused ? 2 : 1}px var(--color-logo-primary)`,
    },
  }),
  valueContainer: (base) => ({ ...base, paddingInline: 12, paddingBlock: 0 }),
  placeholder: (base) => ({
    ...base,
    color: "color-mix(in srgb, var(--color-text) 60%, transparent)",
  }),
  indicatorSeparator: () => ({ display: "none" }),
  dropdownIndicator: (base) => ({
    ...base,
    padding: "0 10px 0 4px",
    color: "var(--color-text)",
    svg: { width: 16, height: 16 },
  }),
  menu: (base) => ({
    ...base,
    zIndex: 30,
    overflow: "hidden",
    borderRadius: "var(--radius-card)",
    backgroundColor: "var(--color-background)",
    boxShadow: "inset 0 0 0 1px var(--glass-hairline), var(--shadow-panel)",
  }),
  menuList: (base) => ({ ...base, maxHeight: 220, padding: 4 }),
  option: (base, state) => ({
    ...base,
    padding: "4px 8px",
    borderRadius: 8,
    fontSize: "0.875rem",
    overflowWrap: "anywhere",
    color: "var(--color-text)",
    backgroundColor:
      state.isSelected || state.isFocused
        ? "color-mix(in srgb, var(--color-text) 10%, transparent)"
        : "transparent",
  }),
  noOptionsMessage: (base) => ({
    ...base,
    padding: "4px 8px",
    fontSize: "0.875rem",
    textAlign: "start",
  }),
};

export const Select: React.FC<SelectProps> = React.memo(
  ({
    value,
    options,
    placeholder,
    disabled,
    isLoading,
    isClearable = true,
    onChange,
    onBlur,
    className = "",
    isCreatable,
    formatCreateLabel,
    onCreateOption,
    noOptionsMessage,
    ariaLabel,
    asField = false,
  }) => {
    const selectValue = React.useMemo(() => {
      if (!value) return null;
      const existing = options.find((option) => option.value === value);
      if (existing) return existing;
      return { value, label: value, isDisabled: false };
    }, [value, options]);

    const handleChange = (
      option: SingleValue<SelectOption>,
      action: ActionMeta<SelectOption>,
    ) => {
      onChange(option?.value ?? null, action);
    };

    const sharedProps: Partial<ReactSelectProps<SelectOption, false>> = {
      className,
      classNamePrefix: "app-select",
      value: selectValue,
      options,
      onChange: handleChange,
      placeholder,
      isDisabled: disabled,
      isLoading,
      onBlur,
      isClearable,
      styles: asField ? fieldStyles : selectStyles,
      "aria-label": ariaLabel,
      menuPlacement: asField ? "auto" : undefined,
      ...(noOptionsMessage && { noOptionsMessage: () => noOptionsMessage }),
    };

    if (isCreatable) {
      return (
        <CreatableSelect<SelectOption, false>
          {...sharedProps}
          onCreateOption={onCreateOption}
          formatCreateLabel={formatCreateLabel}
        />
      );
    }

    return <SelectComponent<SelectOption, false> {...sharedProps} />;
  },
);

Select.displayName = "Select";
