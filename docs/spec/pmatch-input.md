# Text in pmatch

A pmatch network reads symbols and a caller gives it text. What comes back is
used to find things in that text: a proofing pipeline marks an error by adding
up the lengths of the tokens and blanks before it, so one byte that goes in and
does not come out puts every later error in the wrong place.

Upstream loses text. Reading one character at a time, it takes a whole grapheme
cluster, asks the alphabet for the longest symbol at its start, and moves past
the cluster whatever part of it that symbol was: `x` with two accents comes back
as `x`, `☺` without the selector that makes it an emoji, a carriage return
without its line feed. Its loop ends at a NUL. It also spells a token with the
symbols matched rather than the characters read, which is a loss of its own once
a symbol may stand for more than one spelling, as it does here.

## Nothing is lost

> [spec:hfst:req:pmatch-input.lossless]
> Every byte of a text given to a pmatch run MUST come back, in either way of
> reading and whatever the text holds. The `input` of the locations `locate`
> returns for it, each vector's first, put end to end MUST be the text. Matching
> the text with a network that replaces none of it, no patterns marked, MUST
> return it.

> [spec:hfst:sem:pmatch-input.copied-text]
> Each input symbol stands for a stretch of the text, and the stretches lie end
> to end and cover it. A location's `input` is spelled with the stretches its
> symbols stand for, and so is whatever a network copies from input to output:
> through an identity, unknown, default or list arc, through a back-reference to
> a capture, or by leaving it unmatched. `match` also prints the stretch where
> an arc's input and output are the same symbol, since the arc changed nothing.
> A location's `output` prints that symbol as the alphabet spells it there: an
> analyser's lemma is the lexicon's to spell.

## One character

> [spec:hfst:sem:pmatch-input.symbols]
> The symbols a text can be read as are those of the alphabet, and of what the
> encoder adds to it, that spell text. An `@...@` symbol (an epsilon, a flag, a
> boundary, a list, any other sign between the parts of a network) is not one of
> them, so the same characters in a text are read as text.

> [spec:hfst:sem:pmatch-input.character+1]
> A character is one extended grapheme cluster, and is read as the first of
> these that applies:
>
> 1. the symbol that spells its composed form (NFC), where that is fewer code
>    points than the text writes it with;
> 2. the symbol that spells the whole of it as the text does, or else its
>    composed form;
> 3. for a carriage return and line feed, the two characters one after the
>    other;
> 4. the symbols that spell it between them, taking the longest at each place,
>    each standing for its own part;
> 5. the longest symbol that spells its start, standing for the whole of it;
> 6. a symbol outside the alphabet, standing for the whole of it.
>
> So a letter matches however its marks are encoded; a lexicon that writes a
> letter and its mark as two symbols matches the pair; and a mark, a selector,
> a skin tone or a joined emoji that the alphabet has no symbol for changes
> neither how its base is matched nor where a token ends, but stays in the text.
> A flag or a syllable of conjoining jamo is a symbol, a run of symbols, or
> outside the alphabet by the same rules.

Case 1 is for the published tokenisers. Their analysers take a letter both ways
and have a symbol for each, but their pattern for a word outside the lexicon
lists the composed letters and the bare marks, not the pairs. A letter read as
its pair would match in the words the analyser knows, and leave every other
word that holds it unmatched text, which no speller sees.

Case 5 is what upstream does with every character it knows the start of. The
alternative, reading such marks as unknown symbols of their own, would end a
word in the middle of a letter: with the published tokenisers it turns a word
that carries one stray mark into unanalysed text.

> [spec:hfst:sem:pmatch-input.modes]
> Reading one character at a time, that is all. Reading the longest symbol, a
> symbol that spells several characters is taken before the character at its
> start, the longest that applies, and only where it ends at the end of a
> character; anything else is read one character at a time.

> [spec:hfst:sem:pmatch-input.outside-alphabet]
> A character outside the alphabet is numbered past the alphabet, and
> canonically equivalent ones alike. The run MAY forget them between texts and
> MUST NOT let the number of distinct ones it has read, in one text or over its
> life, change the text that comes back.

## However long a word

> [spec:hfst:req:pmatch-input.any-stack]
> Natively, no text may overflow the stack of the thread it is matched on, from
> 2 MB up. A match recurses along the paths it follows, as deep as the archive
> allows, so one that goes deeper than the caller's stack may hold MUST be tried
> again on a stack sized by what the archive allows, and answer as it would have
> on a caller's stack large enough. Past what the archive allows, a token is not
> matched whole, and its text comes back in pieces.
