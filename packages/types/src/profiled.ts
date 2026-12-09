import type { Problem } from './error.js';
import type { InferredDescriptor, Input, Profile } from './wire.gen.js';

/** A source a profile could not describe, and why. */
export interface UndescribedSource {
  source: Input;
  problem: Problem;
}

/**
 * What a profile of a program's sources answered: the profile, whose sources are named by their
 * binding; each described source's columns keyed by what the program wrote; and the sources it could
 * not describe, each with its problem.
 *
 * `FossilProgram.describe` in `@fossil-lang/wasm` answers it.
 */
export interface Profiled {
  profile: Profile;
  descriptors: readonly InferredDescriptor[];
  undescribed: readonly UndescribedSource[];
}
