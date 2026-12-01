import { describe, expect, it } from 'vitest';
import { isExternalHref, linkParts } from './linkify';

describe('linkParts', () => {
  it('splits text around an address', () => {
    expect(linkParts('PR at https://github.com/a/b/pull/3 now')).toEqual([
      { text: 'PR at ' },
      { url: 'https://github.com/a/b/pull/3' },
      { text: ' now' },
    ]);
  });

  it('leaves sentence punctuation and an unopened bracket as text', () => {
    expect(linkParts('see https://x.dev/a.')).toEqual([{ text: 'see ' }, { url: 'https://x.dev/a' }, { text: '.' }]);
    expect(linkParts('(see https://x.dev/a)')).toEqual([{ text: '(see ' }, { url: 'https://x.dev/a' }, { text: ')' }]);
    expect(linkParts('https://en.wikipedia.org/wiki/Foo_(bar)')).toEqual([{ url: 'https://en.wikipedia.org/wiki/Foo_(bar)' }]);
  });

  it('keeps text with no address whole', () => {
    expect(linkParts('nothing here')).toEqual([{ text: 'nothing here' }]);
    expect(linkParts('')).toEqual([]);
  });

  it('finds several, and ignores a bare scheme', () => {
    expect(linkParts('a http://1.io b https://2.io')).toEqual([
      { text: 'a ' }, { url: 'http://1.io' }, { text: ' b ' }, { url: 'https://2.io' },
    ]);
    expect(linkParts('https:// alone')).toEqual([{ text: 'https:// alone' }]);
  });
});

describe('isExternalHref', () => {
  it('is only web and mail addresses', () => {
    expect(isExternalHref('https://x.dev')).toBe(true);
    expect(isExternalHref('mailto:a@b.c')).toBe(true);
    expect(isExternalHref('javascript:alert(1)')).toBe(false);
    expect(isExternalHref('/settings')).toBe(false);
  });
});
