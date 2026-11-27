# Slop signals

The slop score combines three signals. Each is defined on the whole document,
and each is built so that it splits into parts that belong to sentences or
tokens. That split is what the sentence table and the heat map show. This
page derives the signals from their definitions.

Notation: the text is the token sequence x₁ … xₙ. A causal language model
gives, at each position i, a distribution over the next token; position i
predicts token xᵢ₊₁.

## Binoculars

Binoculars (Hans et al., 2024) reads the text with two related models: an
*observer* and a *performer*. Here they are Falcon-7B and
Falcon-7B-Instruct. Let pᵢ be the observer's and qᵢ the performer's
distribution at position i.

**Perplexity.** How surprised the performer is by the text:

    nllᵢ = −log qᵢ(xᵢ₊₁)
    log PPL = mean of nllᵢ over the positions that have a next token

Machine-generated text tends to have low perplexity, because a model picks
likely tokens. Perplexity alone is a poor test, though. A human answer to a
common question can be very predictable, and a model asked to write about
something strange produces surprising text.

**Cross-perplexity.** How surprised the performer is, on average, by what the
observer would predict at the same position:

    xentᵢ = −Σᵥ pᵢ(v) · log qᵢ(v)
    log X-PPL = mean of xentᵢ over the positions

This does not look at the actual next token. It measures how predictable the
next token is *for a language model* in this context: low when the context
makes the continuation obvious, high when many continuations are plausible.

**The ratio.**

    B = log PPL / log X-PPL

B compares the surprise of the actual text with the surprise that a model's
own continuation would cause. Human text is more surprising than a model's
continuation would be (B near or above 1); machine text is about as
surprising as a model's own continuation (B lower). The prompt that made the
text affects both terms alike, so the ratio removes much of its effect.

**Thresholds.** A document is flagged when B < τ. The authors give two
values for this model pair: τ = 0.8536, chosen for a low false-positive rate,
and τ = 0.9015, chosen for the best accuracy. The values hold only for the
exact way the reference implementation computes B: the mean nll runs over
the n − 1 positions that have a next token, and the mean xent over all n
positions, the last one included. The document score keeps that alignment.
The reference reads at most 512 tokens; longer texts are read in windows of
512 tokens, each starting with the last 256 tokens of the one before as
context, so every position is scored once.

### Per-token margins

For any range S of tokens, such as one sentence, define

    B_S = Σ_{i∈S} nllᵢ / Σ_{i∈S} xentᵢ.

Since every xentᵢ is positive, the decision B_S < τ can be rearranged:

    B_S < τ  ⇔  Σ nllᵢ < τ · Σ xentᵢ  ⇔  Σ_{i∈S} mᵢ > 0,
    where mᵢ = τ · xentᵢ − nllᵢ.

So the decision on any range is the sign of a sum of per-token terms. A token
with mᵢ > 0 pushes its range towards "machine-generated", and one with
mᵢ < 0 pushes it towards "human". The heat map shows mᵢ averaged over a
window of 24 tokens centred on each token, with τ the low false-positive
threshold. For the whole document the identity holds up to the reference's
alignment above (one extra xent term and the n − 1 versus n normalisation).

Each sentence of at least 8 tokens gets a suspicion

    σ((τ − B_S) / s),

where σ is the logistic function and s = 0.9015 − 0.8536 is the gap between
the two thresholds. It is 1/2 at the threshold and grows as B_S falls below
it.

## Detector

The second signal is desklib's AI text detector, a DeBERTa-v3-large encoder
with a classification head. The encoder gives a hidden vector hᵢ for each of
the n tokens. The head averages them and applies one linear layer:

    ℓ = w · (1/n) Σᵢ hᵢ + b,    P(machine) = σ(ℓ).

Because averaging and the linear layer are both linear, the logit is a sum of
per-token terms:

    ℓ = Σᵢ (w · hᵢ + b) / n.

The text is flagged when σ(ℓ) ≥ t, that is when ℓ ≥ logit(t), with t = 0.5
by default. For a sentence S, ℓ_S is the mean of w · hᵢ + b over its tokens:
the logit that the head would give those hidden vectors alone. Its suspicion
is σ(ℓ_S − logit(t)), again 1/2 at the threshold. The hidden vectors depend
on the whole window around a sentence, so these terms tell how the decision
for this document divides among its tokens, not how the sentence would score
on its own.

The model reads at most 768 tokens. A longer text is split into windows of
nearly equal size. The document logit is the mean of the window logits
weighted by their token counts, which is again Σᵢ (w · hᵢ + b) / N over all N
tokens.

## Phrase markers

The third signal counts words and phrases that machine-generated text uses
much more often than human text. The word, two-word and three-word lists come
from the slop-forensics project, which built them by comparing word
frequencies in model output with human writing. The lists were made from
text that was lower-cased, split into words and stripped of common words such
as "a" and "the", so the text is matched after the same steps and every match
is mapped back to the original characters. Patterns of the form "not X but Y"
("not just a tool, but a partner") are matched too.

A sentence with k markers gets the suspicion k / (k + 1): 0 for none, 1/2
for one, and closer to 1 for more.

## Combining the signals

Each signal gives a sentence a suspicion between 0 and 1 that is 1/2 at the
signal's own decision point. A sentence's rank is the mean of the suspicions
that it has (short sentences have no Binoculars value). The report lists the
ten sentences with the highest rank, with the reasons from each signal. The
document scores are reported separately, each with its threshold, so that
each signal can be read on its own.

## Calibration

The published thresholds come from text that older models wrote. Detectors
catch newer models less often, and human writing in your field may score
differently from the authors' data. `awm calibrate slop DIR` sets the
thresholds from your own human-written documents.

The false-positive rate of a threshold is the share of human-written
documents that it flags. Given n human documents with Binoculars scores
sorted as s₍₁₎ ≤ … ≤ s₍ₙ₎ and a target rate α (1 % by default), let
k = ⌊α · n⌋. The threshold τ = s₍ₖ₊₁₎ flags the documents with B < τ, which
are at most the k lowest: a rate of at most α on these documents. The
detector flags high values, so its threshold is set just above the
(k + 1)-th largest probability, which again flags at most k documents.

With fewer than 1/α documents, a sample cannot show a rate as small as α, so
calibration leaves the published value in place; it needs at least 100
documents for α = 1 %. More documents give a
better estimate of the rate on new text. The best-accuracy Binoculars
threshold needs machine-generated text as well, so calibration leaves it
unchanged.

The command prints a `[gpu.slop_thresholds]` table for the GPU worker
configuration. Reports mark thresholds that come from calibration.
