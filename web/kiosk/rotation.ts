import type { CSSProperties } from 'vue';

/**
 * Turns the whole page, for a screen that hangs on its side. At 90 and 270 the
 * box is as wide as the screen is high; turned around the centre, it fills the
 * screen again.
 */
export function rotationStyle(degrees: number, preview = false): CSSProperties {
  const sideways = degrees === 90 || degrees === 270;
  // A preview is on a screen that stands upright: the frame as it looks on the wall.
  if (preview) {
    return {
      width: sideways ? 'min(100vw, 56.25vh)' : '100vw',
      height: sideways ? 'min(100vh, 177.78vw)' : '100vh',
      transform: 'translate(-50%, -50%)',
    };
  }
  return {
    width: sideways ? '100vh' : '100vw',
    height: sideways ? '100vw' : '100vh',
    transform: `translate(-50%, -50%) rotate(${degrees}deg)`,
  };
}
