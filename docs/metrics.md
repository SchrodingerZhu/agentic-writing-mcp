# Slop measures

The slop score tells how much a paper looks like the papers that AI
research agents write. It does not ask a language model whether the text
sounds generated. Detectors that do so were built on text of older models
and miss most text of current ones. Instead the score counts habits that
set agent-written papers apart from human-written papers on the same
topics: sections that never use each other, text that restates earlier
sections, citations listed one at a time, and results without a single
concrete example.

Four measures come from Oh et al., "Science or Slop?" (2026), which also
publishes SciSlopBench: 390 papers by AI research agents, each paired with a
human-written paper on the same topic. A fifth measure, the word reuse
distance, comes from Wang, Ding and He, "Ranking Human and LLM Texts Using
Locality Statistics" (2026). This page derives each measure from its
definition.

Every measure counts *units* of a paper, such as sentences, and its score is
the share of the units that show the pattern:

    s = flagged units / units.

So 0 means no unit shows the pattern and 1 means every unit does. Higher is
more like the AI-written papers. A measure that has no units in a paper does
not apply to it, and the report says why.

## Reading the paper

The measures read LaTeX best. Send the whole paper as one text, with every
`\input` and `\include` inlined. The *body* is the text before the appendix,
the acknowledgements or the bibliography, whichever comes first. The
measures read the body, except where a definition says otherwise.

Two views of the body are used. The *structure* is the sections, labels,
references, citations, floats and tables. The *prose* is the running text,
read with the front ends of the [ASD-STE100 check](ste.md): floats, captions,
listings and quotations are left out, and each math formula, reference or
citation becomes one placeholder word. Placeholders count as words but never
match each other. Every finding points at a line and column of the text you
sent.

Markdown and plain text carry less structure, so the measures do what the
markup allows. Headings are the sections; in plain text a heading is a short
line of its own, numbered ("3 Method") or with a usual title such as
"Introduction". Captions such as "Figure 2:" or "Table 1." declare objects,
and printed references such as "Figure 2", "Table 1" or "Eq. (4)" point to
them. Citations are numeric ("[12]", "[3, 5-7]"), Pandoc ("[@key]") or
author-year ("(Smith et al., 2020)", "Smith and Doe (2019)"). Plain text has
no tables, so the evidence gap does not apply to it.

## Cross-section references

A section of a paper exists for the others: the method section defines what
the experiments use, and the experiments produce the table that the
discussion interprets. When no other section ever points to a section or to a
figure in it, that part stands alone. Papers written by agents are often
assembled this way, one section at a time.

The units are the *objects* a paper declares: every body section, and every
figure, table, equation, algorithm or theorem labelled in a body section.
The *home* of an object is the section that holds it. An object is flagged
when no section other than its home refers to it:

    h(o) = 1  if no section other than home(o) refers to o.

A section refers to an object with a reference command (`\ref`, `\cref`,
`\autoref` and other commands with "ref" in their name), a printed section
number ("Section 4", "Sec. 3.2", "Appendix B"), a neighbouring section ("the
previous section") or a named one ("in the Method section"). A label written
at a section heading names the section itself; one at a subsection heading
names the subsection, an object of its own.

Two kinds of references do not count:

- **References from the home section.** "Table 2 shows our results", written
  next to Table 2, is good practice, and it neither helps nor hurts. Only
  other sections count.
- **The roadmap.** The first section often ends with "Section 2 reviews ...,
  Section 3 presents ..., Section 4 evaluates ...". These references visit
  later sections in increasing order and show no section building on
  another. The longest such run of at least two references in the first
  section is left out.

References into the appendix count for the section that makes them, but the
appendix declares no objects.

*Example.* A paper has three sections. The introduction refers to the
method; the method refers to Figure 1 in the method section and to the
introduction. The objects are the three sections and Figure 1. The
introduction and the method are referred to by another section; the
experiments section and Figure 1 are not. The score is 2/4 = 0.5. The
finding for Figure 1 reads "Figure 1 (fig:arch) is referred to only inside
Section 2 (Method); no other section uses it."

## Macro redundancy

An agent that writes each section on its own repeats itself: the
introduction lists the contributions, the method opens with the same
sentences, and the conclusion repeats them once more.

The units are the sentences of at least eight words in the abstract and the
body sections. Statements such as an ethics or an impact statement are left
out. A run of eight consecutive words is *first seen* in the earliest
sentence that holds it. A word of a sentence u is *covered* when it lies in
a run of eight words first seen in an earlier sentence of a different
section. With C(u) the covered words of u,

    h(u) = 1  if |C(u)| / |u| ≥ 1/2.

Eight words are long enough that common phrases such as "in this paper we
propose" do not match, and short enough that a sentence copied with one
word changed still does. Runs with a placeholder do not match, so two
sentences that differ only in their formulas or citations are not copies.
Repetition within one section does not count: the measure looks for text
that crosses sections.

## Citation isolation

Related work is more than a list. Human-written papers group the works they
cite, compare them and relate them to each other; agent-written papers
often give each cited work its own sentence and leave it there.

The units are the citing sentences of the introduction and the related-work
section (by its title: "Related Work", "Background", "Preliminaries" and
similar). A sentence *weaves* when it cites two or more works, and it is
isolated otherwise:

    h(u) = 1  if u cites fewer than two works.

"Smith et al. [3] propose X." is isolated. "X was proposed by [3] and later
extended to graphs [5]." and "Several methods address this [3, 5, 8]." weave.
A sentence that relates one work only to the present paper ("Unlike [3], we
...") is isolated too: it does not place the work among the others. With
fewer than eight citing sentences, the score is marked *weak*.

## Evidence gap

A paper that reports aggregate numbers, such as accuracies averaged over a
test set, has run on concrete inputs and produced concrete outputs. Human
authors usually show some: an example input, a generated output, a failure
case. Agent-written papers often show none.

The unit is the paper. The measure applies when the body has a *result
table*: a table with at least two data rows and four numeric cells. Header
rows and rows that only name a group do not count as data rows. The paper is
flagged when it shows no *exhibit* anywhere, the appendix included:

    h(p) = 1  if the paper has no exhibit.

An exhibit is a display of material the work consumed or produced (a
`verbatim`, `lstlisting`, `minted`, `quote`, `quoting`, `tcolorbox` or
`mdframed` environment, or a code block or block quote in Markdown), a
caption that announces an example, a case or a failure ("An example of ...",
"Case study", "Failure cases", "Qualitative results", "Sample outputs"), or a
quotation of 40 to 600 characters outside the related work. One exhibit
anywhere closes the gap. This is the one measure that reads the appendix,
since examples are often placed there.

## Word reuse distance (nDMD)

The fifth measure looks at the words themselves. Take the words of the body
w₁ … wₙ, in lower case. The *reuse distance* of a word that occurred before
is the number of distinct words from its previous occurrence up to and
including itself. In "the cat saw the dog", the second "the" has the
distance 3: since the first "the" come "cat", "saw" and "the". A word repeated
at once has the distance 1.

With D the reuse distances of the repeated words and A the distinct words,
the normalized data movement distance is

    nDMD = (Σ_{d∈D} √d + Σ_{i=1}^{|A|} √i) / (|D| + |A|).

The second sum gives each first occurrence the distance it would have if
the distinct words came before the text, in reverse order of their first
use; the i-th distinct word gets √i. The denominator is n, so nDMD is a mean
over all words. The square root keeps a few distant reuses from dominating.

nDMD grows with the length of the text, since a longer text has more
distinct words to lie between two uses of a word. To compare papers of
different lengths, the measure is the mean nDMD over consecutive windows of
500 words of the body prose; a body shorter than 500 words gets none.

Wang, Ding and He found that human text scores higher than text of the
models they tested, such as ChatGPT, Davinci003, BLOOMz and FLAN-T5. On
SciSlopBench it is the other way round: the AI-written paper has the higher
nDMD in 91 % of the pairs, in 99 % of the 143 pairs from the FARS agent,
whose papers come with their LaTeX source, and in 86 % of the 247 pairs from
Agents4Science 2025, most of which were reconstructed from PDF. The
human-written papers return to the same terms, symbols and names sooner than
the agents do. The report therefore treats a higher nDMD as more like the
AI-written papers. This direction rests on this one benchmark.

## The aggregate score

The measures belong to *planes*, which group what they look at:

| Plane | Measures |
|---|---|
| Structure | cross-section references, macro redundancy |
| Argument | citation isolation |
| Artifacts | evidence gap |
| Word reuse | nDMD |

The aggregate averages the scores within each plane, then averages the
planes. With J_k(p) the measures of plane k that apply to paper p, and K(p)
the planes with at least one,

    S(p) = 1/|K(p)| · Σ_{k∈K(p)} 1/|J_k(p)| · Σ_{j∈J_k(p)} s_j(p).

Averaging the planes first keeps the two structure measures from counting
twice as much as the others.

nDMD is not a share, so before averaging it becomes one: the share of the
benchmark's human-written papers with a lower nDMD. It uses the median m and
the interquartile range q of those papers' scores and takes them as normally
distributed. For a normal distribution, the interquartile range is 1.349
standard deviations, and the distribution function Φ is close to the
logistic function, Φ(z) ≈ σ(1.702 z). So

    s_nDMD = σ(1.702 · 1.349 · (nDMD − m) / q).

## Reference values

Each score is reported with where the papers of SciSlopBench score. The
values below come from scoring the benchmark's 773 papers (383
human-written, 390 AI-written) with this implementation; the benchmark gives
each paper's LaTeX up to its appendix. `crates/awm-slop/examples/benchmark.rs`
computes them.

| Score | Papers | 10 % | 25 % | 50 % | 75 % | 90 % |
|---|---|---|---|---|---|---|
| Cross-section references | human | 0.61 | 0.72 | 0.81 | 0.89 | 0.94 |
| | AI | 0.88 | 0.93 | 1.00 | 1.00 | 1.00 |
| Macro redundancy | human | 0.000 | 0.000 | 0.000 | 0.006 | 0.012 |
| | AI | 0.000 | 0.000 | 0.014 | 0.039 | 0.068 |
| Citation isolation | human | 0.20 | 0.29 | 0.41 | 0.54 | 0.63 |
| | AI | 0.29 | 0.50 | 0.67 | 0.85 | 0.93 |
| Evidence gap | human | 0 | 0 | 1 | 1 | 1 |
| | AI | 1 | 1 | 1 | 1 | 1 |
| nDMD | human | 7.63 | 7.96 | 8.25 | 8.60 | 8.89 |
| | AI | 8.60 | 8.94 | 9.19 | 9.49 | 9.86 |
| Aggregate | human | 0.26 | 0.36 | 0.49 | 0.58 | 0.65 |
| | AI | 0.56 | 0.66 | 0.75 | 0.81 | 0.83 |

Since the benchmark texts stop before the appendix, a paper whose only
examples are in its appendix has an evidence gap of 1 here. With their
appendices, about a quarter of the human-written papers to which the
measure applies would score 0 instead, so the human values of the evidence
gap and of the aggregate are somewhat high.

## Agreement with the published scores

The authors publish each measure's score for every benchmark paper. The
*pairwise accuracy* of a score is the share of pairs, among those where both
papers have one, in which the AI-written paper scores higher; ties count
half.

| Score | Pairwise accuracy | Published | Spearman correlation with the published scores |
|---|---|---|---|
| Cross-section references | 0.909 | 0.905 | 0.998 |
| Macro redundancy | 0.717 | 0.723 | 0.983 |
| Citation isolation | 0.792 | 0.793 | 0.997 |
| Evidence gap | 0.638 | 0.764 | 0.732 |
| nDMD | 0.908 | | |
| Aggregate of the four | 0.817 | 0.877 | |
| Aggregate with nDMD | 0.921 | | |

The first three measures agree with the published scores on nearly every
paper. The published evidence gap was measured with the appendix, which the
benchmark texts leave out: 74 human-written papers show their examples only
in the appendix, and that accounts for almost all of the difference. Adding
nDMD as a fourth plane raises the pairwise accuracy of the aggregate from
0.817 to 0.921. Taking the median and the spread of the human-written
papers from one half of the pairs and testing on the other half gives 0.91
and 0.93, so the gain does not come from fitting the values to the pairs
they are tested on.

## Limits

The score compares a paper with one benchmark: papers by AI research
agents, from computer science to the life and social sciences, and
human-written papers on the same topics. Other fields, other agents and
other writing habits may score differently. A high score shows that a paper shares habits of those agents,
not who wrote it. The findings are the useful part: each points at a
section, an object or a sentence that a reader may find disconnected,
repeated or unsupported.
