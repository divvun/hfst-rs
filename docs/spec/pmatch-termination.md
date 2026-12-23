# Pmatch termination

A pmatch network has arcs that read nothing: epsilons, flag diacritics, calls to
other nets, contexts. A loop of them can be gone round for ever without reading
a letter, and upstream's engine has nothing against it but a limit on the depth
of its recursion, 5,000 levels in the archives we publish. That bounds one path
and not their number: with two flags to choose between, 5,000 levels are 2^5000
paths. Upstream never returns.

A plain epsilon that comes back to where it was is already refused, by
`take_epsilons`. That says nothing about flags, on purpose: a flag arc that
changes a flag has gone somewhere new although the state is the same.

The case at hand is Finnish's published tokeniser. A build rule left the lexicon
out and kept two filters that put flags wherever they like, so in place of the
analyser it had a few states that read any symbol, five of them with a flag
leading from each to each. It never tokenised a single letter, here or upstream.
Refusing to go round a loop twice is not enough for such a network: there are
325 ways through five states that visit none twice, and a word has them again at
every letter.

## Once each

> [spec:hfst:sem:pmatch-termination.situation]
> A situation is what settles everything a match may still do, and everything it
> has written: the net and the state in it, the place in the text, the flags
> with their values, the context being checked if any, what has been entered,
> captured and called and is still open, and the tape. The weight is not part of
> it.

> [spec:hfst:req:pmatch-termination.once]
> A match that needs more recursion than the archive allows MUST NOT go into a
> situation it is still in, nor again into one it has been in, unless it is now
> cheaper. It gives each reading, a tape with all the marks on it, once and at
> its least weight. So a loop that reads and writes nothing, whatever arcs it is
> made of and however many ways lead round it, costs no more than its
> situations. No reading is lost but one that lies past the recursion allowed on
> the way first tried to a situation.

> [spec:hfst:sem:pmatch-termination.context]
> Whether a negative context matches is something a match finds out each time it
> checks one: a situation seen in one check says nothing in the next.

Only a match that has reached the limit pays for this, and only its readings can
differ from upstream's:

> [spec:hfst:sem:pmatch-termination.unchanged]
> A match within the recursion the archive allows gives the readings upstream
> gives, as many times as upstream does: how often a reading comes back is part
> of what `hfst-tokenize` promises to print.

A network that loops is a mistake more often than not, and one that is hard to
see from what it prints. So a run says it once, as a warning, when a match has
come round to a situation it was still in.
