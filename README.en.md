<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-en-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/hero-en-light.png">
    <img src="docs/assets/hero-en-light.png" alt="Protokol: a meeting transcript with speakers and times that stays on your Mac" width="100%">
  </picture>
</p>
<p align="center">
  <a href="../../releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/pulmanovsky/protokol?label=download"></a>
  <img alt="macOS Apple Silicon" src="https://img.shields.io/badge/macOS-Apple%20Silicon-3f6fb5">
  <a href="LICENSE.md"><img alt="MIT" src="https://img.shields.io/badge/license-MIT-6b6f76"></a>
</p>

<p align="center"><a href="README.md">Українська</a> · <b>English</b></p>

Protokol records a meeting, makes a transcript with names and times, and prepares a document from it. All of this runs on your Mac, with no cloud services. The interface and documents are in Ukrainian.

## Who it is for

For anyone whose meetings include things that must not fall into the wrong hands: public bodies and communities, lawyers, doctors, businesses, NGOs, journalists. And for anyone who simply does not want their conversations in someone else's cloud.

## Why it is built this way

- **Everything stays on your Mac.** Recording, speech recognition, speakers and the document work without a network.
- **No accounts or subscriptions.** No sign-up, no monthly fee, no servers of ours.
- **Open source.** Anyone can check what the app does and does not do.
- **Ukrainian first.** Recognition is tuned for living speech: surzhyk, anglicisms, proper names.
- **A verbatim transcript.** Only what was actually said. The language model only condenses each speaker's remarks; the final word always belongs to a person.
- **Free.** MIT licence.

## What it does

**Recording.** A call in Google Meet, Zoom or Teams, or a conversation in a room: microphone and Mac sound. While recording, the text appears on screen as a draft. After recording, the whole sound is recognised again, more accurately.

**Google Meet in the app's window.** A Meet link opens in Protokol's own window. Each participant's voice is recorded separately, so lines carry the names from Meet, even when people talk at the same time. Recording never starts by itself: the app only offers to start it.

**Who spoke.** For other meetings voices are separated automatically, and familiar people are recognised next time.

**Transcript.** Lines like "Name · 00:03". Click a word to hear it. Unsure words are underlined. Corrections of names and abbreviations are remembered; other corrections are offered as hints.

**Learning on your Mac.** The recognition model learns from the transcripts you have checked. Training runs at night on the same Mac. A new model is switched on only if it makes fewer errors than the previous one.

**Document.** A summary per speaker and an overall summary of the meeting, by the chosen template. Save as DOCX or PDF, copy the whole transcript or one speaker.

**Calendar.** Meeting reminders from an iCal link or an .ics file.

**Problem reports.** The app gathers its technical journal, without any text or names, into one file. You see every file before it is saved and decide yourself whether to pass it on.

## How it works

Recording → Recognition → Who spoke → Transcript → Document. Every step runs on your Mac.

## Install

1. Download the `.dmg` from [Releases](../../releases/latest).
2. Drag **Протокол** to Applications.
3. The app is not notarised by Apple. On first launch open System Settings → Privacy & Security → **Open Anyway**.
4. Allow the microphone and Mac sound recording (needed for the other participants' voices).
5. Download the models. The app offers models that fit the Mac's memory.

Details: [docs/en/install.md](docs/en/install.md).

## Requirements

| | |
|---|---|
| Computer | Apple Silicon Mac (M1 or newer) |
| System | macOS 14.4 or newer |
| Memory | 16 GB for the transcript and the document. On Macs with 24 GB or more a larger model (Gemma 4 26B) writes the document, faster and more completely. On 8 GB no document is made |
| Disk | about 15 GB free on a 16 GB Mac, about 25 GB on a Mac with 24 GB or more |

## Updates

Once a day the app asks GitHub whether a new version is out and offers to install it. The check can be turned off in Settings → «Про програму». What changed in each version is on the [Releases](../../releases) page.

## Documentation

[Install](docs/en/install.md) · [Recording and transcript](docs/en/recording.md) · [Document](docs/en/document.md) · [Privacy](PRIVACY_POLICY.md)

## Licence and credits

MIT. Protokol is based on [Meetily](https://github.com/Zackriya-Solutions/meetily) by Zackriya Solutions (MIT). Model and library licences: [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Build from source: [CONTRIBUTING.md](CONTRIBUTING.md).
