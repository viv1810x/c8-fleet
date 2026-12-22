# Fleet on Google Play

Everything the Play Console asks for, in the order it asks. The texts are in [`listing.txt`](listing.txt); the
pictures are made by `packaging/make-shots.sh` and `packaging/make-graphics.sh`.

## Before anything else

- **A paid app must be paid from the start.** The price is set under *Monetise → Products → App pricing* before the
  first release goes out. An app that was ever published as free can never be given a price.
- **A paid app needs a payments profile.** *Setup → Payments profile* (name, address, bank account, tax details).
  Google checks it, and that can take a few days.
- **A new personal developer account cannot publish straight away.** If the account was created as a personal
  account after 13 November 2023, Google first wants a closed test with at least 12 testers who stay in for 14
  days, and only then gives access to production. An organisation account or an older personal account goes
  straight to production. Either way Google reviews a new app, which usually takes from a few hours to a few days.

## 1. Create the app

*All apps → Create app*: name `Fleet: PC & 3D Printer Remote`, default language English (United States), **App**
(not game), **Paid**.

## 2. The store listing (*Grow → Store presence → Main store listing*)

| Field | What goes in |
| --- | --- |
| App name (30) | `Fleet: PC & 3D Printer Remote` |
| Short description (80) | in `listing.txt` |
| Full description (4000) | in `listing.txt` |
| App icon | `website/icon.png` (512 × 512) |
| Feature graphic | `feature-graphic.png` (1024 × 500) |
| Phone screenshots | `phone-1.png` to `phone-8.png` (1080 × 1920) |
| Category | Tools |
| Tags | Remote control, Utilities |
| Email | An address you are happy to show publicly; Google prints it on the listing |
| Website | <https://viv1810x.github.io/c8-fleet/> |
| Privacy policy | <https://viv1810x.github.io/c8-fleet/privacy.html> |

## 3. App content (*Policy → App content*)

| Question | Answer |
| --- | --- |
| Privacy policy | <https://viv1810x.github.io/c8-fleet/privacy.html> |
| Ads | No, the app contains no ads |
| App access | All functionality is available without special access. In the note for reviewers: "Fleet controls the user's own computers through the free, open-source Fleet Agent, installed with one command from the website. Without a computer the app shows its introduction, Settings and the pages for adding machines." |
| Content rating | Category *Utility, productivity, communication or other*; no to every question (violence, sexuality, language, drugs, gambling, user-made content, sharing location, buying things). Result: Everyone |
| Target audience | 18 and over |
| News app | No |
| Data safety | See below |
| Government app, financial features, health | No, none, none |
| Advertising ID | The app does not use an advertising ID |

### Data safety

Fleet's own code sends nothing to the developer or to anyone else. The one thing that leaves the phone for a
company is what Google's QR scanner library (ML Kit) reports to Google about itself, so that is what is declared:

- Does your app collect or share any of the required user data types? **Yes**
- Is all of the user data collected by your app encrypted in transit? **Yes**
- Do you provide a way for users to request that their data is deleted? **No** (it is Google's diagnostic data;
  Fleet holds no copy)
- Data types: **App info and performance → Diagnostics**, and **Device or other IDs**. For each: *Collected*, not
  shared; not processed ephemerally; collection is **required** (users cannot turn it off); purpose **Analytics**.

### Foreground service (*App content → Foreground service permissions*)

The app declares `FOREGROUND_SERVICE_SPECIAL_USE` for the link between the phone and the user's own computer.

- Type: **Special use → Other**
- Description: "When the user pairs the phone with the Fleet app on their own computer, a foreground service keeps
  one encrypted connection to that computer open, with a visible notification. Through it the computer shows the
  phone's battery and what is playing, sends play, pause, next and volume, and can make the phone ring when it is
  lost. If the service were stopped or deferred, these would stop working until the app is opened again, and a
  lost phone could not be rung. The user starts it by pairing and stops it from the notification or in the app."
- **A video is asked for.** Record the phone's screen for under a minute: open Fleet, tap the link icon at the top
  of the list, *Scan QR code*, scan the pairing code that Fleet on the computer shows, pull down the notifications
  to show "Fleet is connected to your computer", then press play or change the volume from the computer so that
  the phone reacts. Upload it as an unlisted video and paste the link.

### Notification access

Not a permission the Console has a form for, but Google's User Data policy applies: the app must say what it
reads and get a yes before sending the user to the system switch. Fleet 2.0 does: a sheet titled "Show this
phone's notifications on your computer?" names what is read (app name, title, text), where it goes (only the
user's paired computer, encrypted) and that it can be switched off, and only *Agree and continue* opens the
system page. The privacy policy says the same.

## 4. The release (*Release → Production*, or *Testing → Closed testing* if the account needs it)

1. *Create new release*. At **App signing**, take Google's suggestion (Google makes and keeps the app's signing
   key; the file below is signed with the upload key). Note: a copy installed from the Android file on GitHub is
   signed with a different key than the copy from Play, so one cannot update the other; whoever has the GitHub
   copy removes it before installing from Play.
2. Upload `fleet-2.0.0-play.aab` (version 2.0.0, code 2000000, Android 7 and newer, 64-bit ARM, built for 16 KB
   memory pages).
3. Release name `2.0.0`; release notes from `listing.txt`.
4. *Countries / regions*: choose where to sell. Then *Monetise → Products → App pricing*: set the price (USD 0.99;
   Google works out the other currencies, and adds tax where it applies).
5. *Review release → Start roll-out*.

## What was and was not tried

The app's screens were checked end to end in a browser against stand-in machines and printers (the suites under
`packaging/test-*.sh`), and the Android file was checked for its signature, version, permissions and 16 KB
alignment. **It was not run on a phone**: no phone or emulator was at hand for that build. Install
`fleet-2.0.0-android.apk` on a phone and go through adding a computer, the screen, a printer, the lock and a
backup before sending the release to review.
