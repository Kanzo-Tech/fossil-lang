/** The tag tables: lexer names and semantic kinds → `@lezer/highlight` tags. */
import { tags } from '@lezer/highlight';
import { describe, expect, it } from 'vitest';

import { LEXICAL_KINDS, TAG_BY_NAME, semanticTagFor } from '../src/tags.js';

describe('TAG_BY_NAME', () => {
  it('gives identifiers no tag — the lexer cannot tell a type from a column', () => {
    expect(TAG_BY_NAME.Ident).toBeUndefined();
  });

  it('gives whitespace no tag', () => {
    expect(TAG_BY_NAME.Whitespace).toBeUndefined();
    expect(TAG_BY_NAME.Newline).toBeUndefined();
  });
});

describe('At', () => {
  it('is an operator: the tag of a value', () => {
    expect(TAG_BY_NAME.At).toBe(tags.operator);
  });
});

describe('semanticTagFor', () => {
  it('maps each kind the compiler names to its tag', () => {
    expect(semanticTagFor('type', [])).toBe(tags.typeName);
    expect(semanticTagFor('function', [])).toBe(tags.function(tags.variableName));
    expect(semanticTagFor('property', [])).toBe(tags.propertyName);
    expect(semanticTagFor('parameter', [])).toBe(tags.attributeName);
    expect(semanticTagFor('variable', [])).toBe(tags.variableName);
    expect(semanticTagFor('namespace', [])).toBe(tags.namespace);
    expect(semanticTagFor('keyword', [])).toBe(tags.keyword);
    expect(semanticTagFor('interpolation', [])).toBe(tags.special(tags.brace));
  });

  it('wraps the default library in tags.standard', () => {
    expect(semanticTagFor('namespace', ['defaultLibrary'])).toBe(tags.standard(tags.namespace));
    expect(semanticTagFor('type', ['defaultLibrary'])).toBe(tags.standard(tags.typeName));
  });

  it('wraps a declaration in tags.definition', () => {
    expect(semanticTagFor('variable', ['declaration'])).toBe(tags.definition(tags.variableName));
    expect(semanticTagFor('type', ['declaration'])).toBe(tags.definition(tags.typeName));
  });

  it('leaves what the lexer names finer to the lexer', () => {
    for (const kind of ['string', 'number', 'operator', 'comment', 'somethingNew']) {
      expect(semanticTagFor(kind, [])).toBeNull();
    }
    expect(LEXICAL_KINDS.has('keyword')).toBe(true);
    expect(LEXICAL_KINDS.has('type')).toBe(false);
  });
});
