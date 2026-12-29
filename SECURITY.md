# Security

Please report a vulnerability privately: on this repository's **Security** tab, choose **Report a vulnerability**. Don't open a public issue for it.

What UnrealBreaks promises, and what counts as a vulnerability if it breaks:

- An API key is stored only in the system's credential store, is sent only to the address it was entered for, and never reaches the window's page.
- The AI can't change a file or run a command without your approval, unless you turned that off. It can't read outside the chat's folder without asking.
- A plugin starts nothing until you turn it on, and the AI can't use its tools without your approval, unless you turned that off.
- Text from an AI, a file or a web page can't run code in the window.

What it does not promise: an approved command runs with your own rights. So does a plugin that is on. There is no sandbox.
