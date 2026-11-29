# How a primate brain wants an interface to behave

Part of the entity docs. Start at [../../CLAUDE.md](../../CLAUDE.md). Written after the owner ran the real shell: "surreal, I'm liking it. Needs to be more physically intuitive and the structures actually need to be representative of what they are... what would be the innate way a monkey's mind would think and interface with things?"

Each rule below reads **fact → rule → in entity**. The facts come from studies of monkeys, newborns, chicks and adults (sources at the end). Only facts that give a concrete design rule are kept. Mockup: `~/Documents/entity-metaphors/7-innate.html`. [?] = contested in the literature.

## The rules

**1. Things persist.** Infants of 3.5–5 months expect a hidden object to still exist, to move along an unbroken path, and to not pass through other objects (object permanence, continuity, solidity) [1, 2].
→ Nothing pops into or out of existence. Things arrive from where they were and leave toward where they go. Hidden means behind or far, never deleted. Two things never overlap unless one is stacked on the other.
→ entity: Ravi's face flies in from his own spot in the people cluster and goes back there. The finished project travels to its spot next to Ravi. Fades are only for light and words.

**2. Every thing has one place.** Primate entorhinal grid cells map visual space even when the eyes only scan, with no walking [3]. People with record memories mostly use places to remember (method of loci), with the hippocampus doing the work [4].
→ One coordinate per thing, at every depth. Moving between depths is travel (camera pulls back and pans), not a switch to another screen. A thing you put down stays where you put it.
→ entity: today's things sit at the inner edge of their own cluster, so pulling back shows them in place inside "everything". "Your whole life" is the same field seen from far away: the field becomes the bright tip ("now") of the life spiral.

**3. People are faces.** Monkeys reared without ever seeing a face still prefer faces and tell them apart [5] [? later work found face areas need face experience, 6]. Primates follow where others look, almost by reflex [7].
→ A person is always a face with eyes, never an icon or a name. The face looks at what it is about. Faces look back at you when you come near.
→ entity: Ravi's eyes turn to the machine he is asking for. Maya's eyes follow your pointer. Ravi smiles when the link arrives.

**4. Agents move like living things; objects only move when pushed.** Chicks hatched in darkness approach biological motion on first sight [8]. Adults see goals and intentions in simple shapes that start, stop and change course on their own [9]. The *onset* of motion (a thing starting by itself) grabs attention and signals life [10].
→ Agents are small self-moving sparks: they accelerate, pause, change direction, hover around their work like foraging insects, and leave. Things never move without a cause: they move when an agent or your hand touches them, and you can see the touch (a nudge, a spark).
→ entity: replaces 6-blank's mechanical orbiting arcs. Sparks fly out from the entity's point, touch the parts they build (each touch nudges the part and fills it in), and the reading agent scans a page line by line like eyes.

**5. What needs you approaches.** Infant and adult monkeys flinch from an expanding shape but not from a shrinking one [11]. A rising, approaching sound is likewise treated as more urgent [12].
→ "Needs you" = the thing comes toward you: it grows, rises off the ground, its shadow widens, and the rest of the world goes out of focus behind it. It stops at arm's length and leans in gently while it waits. Slow, never fast (fast looming reads as a threat). Done or dismissed things recede.
→ entity: replaces "amber glow on an edge". Ravi approaches; the Zoom camera comes forward out of the machine with the ✓ attached, then returns to its slot. Amber stays only as warmth, not as the main signal.

**6. Size and sharpness are distance; distance is "now".** The visual system reads near/far from relative size, blur and haze [13] [? blur alone is a weak cue].
→ Big + sharp + bright = near = now / needs you. Small + blurred + dim = far = later / background. Never use size for anything else (no "big because important" text).
→ entity: depth is drawn only with scale, blur and haze. At "today", the clusters around the edge are dim and soft: still there, just far.

**7. Only one new thing at a time.** A sudden onset captures attention automatically [14, 10].
→ Sudden appearances are reserved for "needs you", one at a time. Everything routine fades or drifts in slowly so it does not steal attention.
→ entity: the status line, labels and depth changes all ease in; only the approaching thing has a sharp start.

**8. The edge sees motion, the center sees detail.** Peripheral vision has low resolution and slow pattern recognition but still catches movement [15].
→ Signals at the edge of the screen are motion and light, never text. Detail (labels, the caption) lives at the center. Bring the thing to the center before asking the eye to read it.
→ entity: Ravi first stirs at the left edge (where his place is) before he comes in; words come only once he is near the middle.

**9. Four at a glance.** Monkeys pick the bigger pile of apple slices only up to about 4 [16]. Adult working memory holds about 4 chunks [17].
→ At most ~4 separate things in focus. More than that becomes one pile (a chunk) you can pull apart.
→ entity: "today" shows 4 things plus 1 pile (6-blank showed 6 loose). The machine has 4 parts. Choices are 2–3.

**10. Things look graspable and have weight.** Monkey premotor "canonical" neurons fire both at the sight of a graspable object and when grasping it: seeing an object is already preparing the hand [18]. Gibson: we perceive what a thing lets us do (affordances) [19].
→ Things have thickness and a contact shadow, rise slightly toward your hand on hover, can be grabbed, lag behind the hand by their weight, can be thrown (they slide and slow down by friction), dropped (small bounce, thud), and stacked (drop one on another). Decisions are physical buttons that sink when pressed. Throwing a proposal away declines it.
→ entity: today's things are physical bodies; the pile spreads when you pull a card; ✕ / talk / ✓ are buttons on the ground.

**11. Sound comes from the thing.** Primates locate sound by the time and level difference between the ears (plus the ear's shape for up/down) [20].
→ Every sound is placed where its thing is, and gets louder as it comes closer. The server hums from where the server sits. A knock comes from where Ravi is. A thrown thing makes its thud where it lands. Off by default.
→ entity: WebAudio HRTF panner per source, toggle top left.

**12. Show the structure as what it is.** (Follows from 3, 10 and the existing "true form" principle.) Recognition is faster for a familiar object than for a symbol that has to be learned.
→ Server = a box with blinking lights that hums. Message = the sender's face with a speech shape. Photo = the photo. Link = chain links. Calendar = a page with a date. Zoom = a video camera. Cost = coins. Running 24/7 = a light circling a cable loop. Wires sag like real cables.
→ entity: replaces 6-blank's outline icons in circles and arrow lines.

## What changes vs 6-blank, what stays

| Kept from 6-blank | Changed (conflict with a rule) |
|---|---|
| Blank by default, one breathing point | Today items had arbitrary slots → each sits on its own cluster's edge (rule 2) |
| Depth today → everything → life, by scroll | Layers were separate planes you fly through, and the same thing could be in two → one field, camera pulls back (rules 1, 2) |
| First-person captions, depth captions, optional voice | Amber edge glow as the main "needs you" signal → the thing approaches (rule 5) |
| The Ravi / 24/7 Zoom demo, ✕ talk ✓ gate, variants, approve, reply, file next to Ravi | Message came from the right edge → comes from Ravi's own place (rules 1, 8) |
| Debug layer on `d`, chats only there | Agents as orbiting arcs → self-moving sparks that touch things (rule 4) |
| Labels on hover, status line only while active | Nodes as circle icons + arrows → real objects + sagging cables (rule 12) |
| The galaxy of your life | Galaxy turned slowly → it stays still; places do not move (rule 2) |
| | 6 loose things in today → 4 + a pile (rule 9); nothing could be touched → grab, throw, stack (rule 10); no positional sound → spatial sound (rule 11) |

## Sources

1. Baillargeon, Spelke & Wasserman (1985), object permanence in 5-month-olds (drawbridge study), *Cognition* 20. Overview: https://www.wikipedia.org/wiki/Renee_Baillargeon ; Baillargeon et al. 2009 review: https://labs.psychology.illinois.edu/infantlab/articles.old/baillargeon_li_ng_yuan2009.PDF
2. Spelke, core knowledge: cohesion, continuity, contact. https://pmc.ncbi.nlm.nih.gov/articles/PMC3665331
3. Killian, Jutras & Buffalo (2012), "A map of visual space in the primate entorhinal cortex", *Nature* 491. https://pmc.ncbi.nlm.nih.gov/articles/PMC3565234
4. Maguire, Valentine, Wilding & Kapur (2003), "Routes to remembering: the brains behind superior memory", *Nature Neuroscience* 6. https://pubmed.ncbi.nlm.nih.gov/12483214/
5. Sugita (2008), "Face perception in monkeys reared with no exposure to faces", *PNAS* 105. https://pmc.ncbi.nlm.nih.gov/articles/PMC2224224
6. Arcaro, Schade, Vincent, Ponce & Livingstone (2017), "Seeing faces is necessary for face-domain formation", *Nature Neuroscience*. https://pmc.ncbi.nlm.nih.gov/articles/PMC5679243
7. Emery (2000), "The eyes have it: the neuroethology, function and evolution of social gaze", *Neurosci. Biobehav. Rev.* 24. https://pubmed.ncbi.nlm.nih.gov/10940436/
8. Vallortigara, Regolin & Marconato (2005), "Visually inexperienced chicks exhibit spontaneous preference for biological motion patterns", *PLoS Biology*. https://pmc.ncbi.nlm.nih.gov/articles/PMC1150290
9. Heider & Simmel (1944), "An experimental study of apparent behavior", *Am. J. Psychol.* 57. https://www.cs.uky.edu/~sgware/reading/papers/heider1944experimental.pdf
10. Abrams & Christ (2003), "Motion onset captures attention", *Psychological Science* 14. https://pubmed.ncbi.nlm.nih.gov/12930472/
11. Schiff, Caviness & Gibson (1962), "Persistent fear responses in rhesus monkeys to the optical stimulus of 'looming'", *Science* 136. https://scilit.com/publications/49df8453bcc422258f0f8c6315a0191b
12. Ghazanfar, Neuhoff & Logothetis (2002), "Auditory looming perception in rhesus monkeys", *PNAS* 99. https://pmc.ncbi.nlm.nih.gov/articles/PMC137788
13. Held, Cooper & Banks (2012), "Blur and disparity are complementary cues to depth", *Current Biology* 22. https://pmc.ncbi.nlm.nih.gov/articles/PMC3298574
14. Yantis & Jonides (1984), "Abrupt visual onsets and selective attention", *JEP:HPP* 10. https://pubmed.ncbi.nlm.nih.gov/2137514/ (1990 follow-up)
15. Strasburger, Rentschler & Jüttner (2011), "Peripheral vision and pattern recognition: a review", *Journal of Vision* 11(5). https://research.aston.ac.uk/en/publications/peripheral-vision-and-pattern-recognition-a-review
16. Hauser, Carey & Hauser (2000), "Spontaneous number representation in semi-free-ranging rhesus monkeys", *Proc. R. Soc. B* 267. https://pmc.ncbi.nlm.nih.gov/articles/PMC1690599
17. Cowan (2001), "The magical number 4 in short-term memory", *Behavioral and Brain Sciences* 24. https://pubmed.ncbi.nlm.nih.gov/11515286/
18. Murata et al. (1997), "Object representation in the ventral premotor cortex (area F5) of the monkey", *J. Neurophysiol.* 78; review: Rizzolatti & Craighero (2004). https://www.cs.princeton.edu/courses/archive/spr08/cos598B/Readings/RizzolattiCraighero2004.pdf
19. Gibson (1979), *The Ecological Approach to Visual Perception*, ch. 8 "The theory of affordances". https://web.eecs.umich.edu/%7Estellayu/teach/2023action/papers/1979gibsonAffordance.pdf
20. Duplex theory and HRTF localization, review: https://isr.umd.edu/Labs/ISL/BAIL/hrtf_review.pdf ; Web Audio HRTF panning: https://wac.ircam.fr/pdf/wac15_submission_24.pdf
