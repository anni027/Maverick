import React from 'react';

export interface LiquidGlassProps extends React.HTMLAttributes<HTMLDivElement> {
  /** Surface weight. Soft is for nested content, default for primary cards,
   *  strong for overlays/drawers. */
  variant?: 'soft' | 'default' | 'strong';
  /** Enables the slow specular sweep across the surface. */
  shine?: boolean;
}

/**
 * LiquidGlass engine.
 *
 * A single surface primitive built on backdrop-filter: layered translucent
 * white (or faint white in dark mode), a drifting gradient, a bright top edge,
 * a caustic-style border, and an optional moving sheen. The monochrome palette
 * is deliberate — the effect comes from refraction/blur, never hue.
 */
export default function LiquidGlass({
  variant = 'default',
  shine = true,
  className = '',
  style,
  children,
  ...rest
}: LiquidGlassProps) {
  const classes = [
    'liquid-glass',
    `liquid-glass--${variant}`,
    shine ? 'liquid-glass--shine' : '',
    className,
  ]
    .filter(Boolean)
    .join(' ');

  return (
    <div className={classes} style={style} {...rest}>
      {children}
    </div>
  );
}