import type { Config } from './config';

export interface Shape {
  readonly kind: 'circle' | 'square';
  area(): number;
}

type Pair<T> = [T, T];

enum Color { Red, Green = 'green' }

@decorator()
abstract class Base<T extends object> implements Shape {
  readonly kind = 'circle' as const;
  private cache: Map<string, T> = new Map();
  abstract area(): number;
}

export function sum(xs: number[]): number {
  return xs.reduce((a, b) => a + b, 0) satisfies number;
}

let v: unknown = undefined;
const generic = identity<string>('x');
