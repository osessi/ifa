import type { ButtonHTMLAttributes, KeyboardEvent, Ref } from 'react';

type Native = Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'type' | 'className'> & {
  size?: 'regular' | 'small';
  ref?: Ref<HTMLButtonElement>;
};

/**
 * The house button, always `type="button"`. A destructive button can never take the initial
 * focus (no `autoFocus` in its props) and ignores Enter: only a click or Space activates it.
 */
export type ButtonProps =
  | (Native & { variant: 'primary' | 'secondary' | 'plain' })
  | (Omit<Native, 'autoFocus'> & { variant: 'destructive'; autoFocus?: never });

export function Button({ variant, size = 'regular', onKeyDown, ...rest }: ButtonProps) {
  const keyDown = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (variant === 'destructive' && e.key === 'Enter') e.preventDefault();
    onKeyDown?.(e);
  };
  return <button {...rest} type="button" className="ui-btn" data-variant={variant} data-size={size} onKeyDown={keyDown} />;
}
