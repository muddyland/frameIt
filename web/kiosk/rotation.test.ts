import { describe, expect, it } from 'vitest';

import { rotationStyle } from './rotation';

describe('rotationStyle', () => {
  it.each([0, 90, 180, 270])('is upright in a preview of a frame at %i degrees', (degrees) => {
    expect(rotationStyle(degrees, true).transform).toBe('translate(-50%, -50%)');
  });

  it.each([
    [0, '100vw', '100vh'],
    [90, '100vh', '100vw'],
    [180, '100vw', '100vh'],
    [270, '100vh', '100vw'],
  ])('at %i degrees the box is %s by %s', (degrees, width, height) => {
    expect(rotationStyle(degrees)).toEqual({
      width,
      height,
      transform: `translate(-50%, -50%) rotate(${degrees}deg)`,
    });
  });
});
