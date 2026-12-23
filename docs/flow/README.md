# Opening a Spore blind box on CKB

[Process overview](../../README.md#opening-a-spore-blind-box) · [English SRT](spore-blind-box.en.srt) · [中文字幕](spore-blind-box.zh.srt)

https://github.com/user-attachments/assets/1b117297-e48c-48ff-b523-8ae2fdef87f3

The three chapters follow Box 2 and the same recipient through the app,
the backend and a Spore-compatible wallet. The wallet screens and address
are illustrative. The 64-second video has AI-generated English narration
and visible English and Simplified Chinese captions.

## Follow the code

| Time | What happens | Entry points |
| --- | --- | --- |
| 00:00 | The buyer chooses an inventory cell and a recipient. | [Intention payload](../../crates/cid-spore-blindbox-policy/src/lib.rs#L288-L308) |
| 00:21 | The worker finds the request and checks the selected box. | [Scanner](https://github.com/CKBCID/ckb-cid-backend-server/blob/c13d0de2a8d34b71c4cea991381837695010decf/crates/cid-backend-core/src/scan.rs), [host queries](https://github.com/CKBCID/ckb-cid-backend-server/blob/c13d0de2a8d34b71c4cea991381837695010decf/crates/cid-backend-core/src/host_query.rs) and [assembly](../../contracts/cid_spore_blindbox_process/src/ssri.rs#L127-L216) |
| 00:47 | The recipient gets the existing Spore. | [Output checks](../../contracts/cid_spore_blindbox_process/src/verify.rs#L440-L568) and [transfer test](../../tests/src/lib.rs#L483-L524) |

### What the buyer signs

The app encodes the beneficiary script and the exact inventory OutPoint
in `BlindboxPayload`. The Intention names this Process state by its type
script hash. The buyer reviews the price and signs **Tx 1**. The wallet
broadcasts it to CKB. Once confirmed, the Intention holds the payment.
The Spore stays in inventory until settlement.

The video uses 600 CKB for Box 2. The actual payment must cover the largest
of 600 CKB, the box’s minimum price and its cell capacity. The buyer chooses
the box up front. The backend cannot substitute another Spore.

### How the backend handles the request

The indexer returns live Intentions. The backend routes each one by
`process_type_hash` to the registered Process worker. This Process handles
one box at a time. `filter` checks the Intention itself. During `assemble`,
the Process queries the host for the exact box, checks its ownership and
price and proposes **Tx 2**. The worker checks the proposal with the CKB
node before submission.

If the chosen box has already been spent, assembly stops. The Intention
stays live and there is no automatic refund.

### What arrives in the wallet

CKB validates the three inputs and their outputs in one transaction.

| Input | Output after settlement |
| --- | --- |
| Buyer’s Intention | The treasury receives all 600 CKB in this example. |
| Inventory Spore | The recipient controls the same Spore with its ID, content and capacity intact. |
| Process state | The state keeps its identity and pays the miner fee. |

A Spore-compatible wallet can display the collectible once it syncs with
CKB. The recipient has nothing else to sign or claim.

The backend links above point to the version used by this example.
See the [compatibility note](../../README.md#opening-a-spore-blind-box)
before connecting it to the current backend.

## Edit and render

The embedded clip retains the chapter numbers from the original film.
This standalone project numbers the same scenes from 1 to 3 and starts
its own progress bar at zero. The narration and subtitle timings match
the clip.

Use Node.js 22, npm, Chrome, FFmpeg with GIF and AAC support, and ffprobe.
For Chinese glyphs, install PingFang SC, Noto Sans CJK SC or Microsoft YaHei.
Run these commands from `docs/flow`. This directory has its own npm lockfile
and does not participate in Cargo builds.

```sh
npm ci
npm run check
npm run studio
```

[timeline.json](src/timeline.json) contains the lines, translations and
animation cues. The chapter `tag` selects a component
in [index.tsx](src/index.tsx).
[spore.tsx](src/spore.tsx) contains the request, worker and reveal scenes.
[artwork.tsx](src/artwork.tsx) draws the boxes and collectible.
[graphics.tsx](src/graphics.tsx) provides the motion and drawing helpers.

```sh
npm run render -- --draft
npm run render
```

The draft goes to `out/draft.mp4` at half resolution. The full render
writes `spore-blind-box.mp4` at 1080p, updates both SRT files and generates
a preview GIF.
Git ignores MP4 files. To publish a new version, upload it as a GitHub
attachment and replace its standalone URL in this guide and in the
[Spore Blind Box README](../../README.md#opening-a-spore-blind-box).

Set `CHROME_PATH` to use an existing browser and `RENDER_WORKERS` to
limit parallelism.
[render.mjs](render.mjs) adds the audio cues, normalizes the mix and
embeds chapters and subtitles. After changing the visible captions,
render the picture again.

### Narration and timing

The [English narration](public/narration.m4a) uses the ElevenLabs Eric voice
with Eleven v4. The recording keeps its original speech rate, with extra
space for chapter changes and questions. Studio and the renderer play the
same file, so rendering requires no speech service or API key.

In [timeline.json](src/timeline.json), `start` is a caption’s absolute
time in the recording. `at` is its corresponding position on the scene’s
animation clock. Remotion interpolates between those points to keep the
picture in sync with the words.

To change the timing, edit the cue starts and run `npm run voice` to
rebuild [timing.json](src/timing.json). To use a new recording, update
the English and Chinese lines, mark each new start and run
`npm run voice -- /path/to/narration.wav` instead. [voice.mjs](voice.mjs)
processes the entire recording at its original speed and converts cue
times to frame numbers. Keep the first cue at zero and the starts in
strictly increasing order.

Run `npm run check` and `npm run render` after editing. The scene
transitions, on-screen captions, subtitle files and chapter markers all
use the same frame boundaries. Update the chapter table above if the
recording changes.
