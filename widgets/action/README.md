# Actions widget (the generic form)

The widget of each person's command center (stroma-16): every action they may launch, and for each one a form built
from its input schema (`form.js`). Served by stroma-daemon at `/_stroma/v0/widgets/action/`, signed in with the
person's OpenID token through the widget SDK (`../sdk`). `?action=<id>` opens one action's form.
A choice is a list, a space is picked among those the person sees, a secret is a password field (to the API only,
never in a message), a package is a file. The same form exists as a thread of the command center (Element X).

Tests: `cd widgets/action && npm test`.
