# Privacy

The app has no account, no analytics and no ads. Its publisher receives no project, chat or code.

## Kept on the phone

| What | Where |
|---|---|
| Each Mac's key | Keychain, this device only |
| Each Mac's name and addresses, and what it last said (masters, workers, their status, questions and open items) | the app's storage |
| Settings | the app's storage |

Removing a Mac in the app removes what was kept for it. Deleting the app removes the app's storage, which is left out of iCloud and computer backups. iOS keeps Keychain items of a deleted app: the next install of this app removes them at its first start.

## Sent

| To | What |
|---|---|
| Your Mac | what you type, the answers you choose, the photos you pick. Encrypted end to end, directly |
| The notification relay, only if you turn notifications on | the device token Apple gives the app, and the phone's IP address when it registers (held in memory to limit abuse). For each notification: a note only your phone can open, and the Mac's IP address (held in memory to limit abuse). The relay stores and logs nothing; see [relay](../relay/README.md) |
| Apple | the device token, the time and length of a notification, and the words "A master needs you" |

## Permissions

| Permission | Why |
|---|---|
| Camera | to scan the pairing code |
| Face ID | to confirm it is you when you open a session and when you come back to the app. Inside an open session, answers and messages are not asked about again. The titles of waiting questions and open items show on the lists without it |
| Local network | to reach your Mac |
| Notifications | to tell you a question is waiting |

Questions: [issues](https://github.com/trmquang93/master-agent-app/issues).
