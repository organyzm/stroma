# schemas

Public, versioned interfaces: Matrix state events (`<EVENT_NS>.node`, `<EVENT_NS>.kinds`),
action inputs (`schemas/actions/`) and the HTTP API (`/_stroma/v0`).
Filled by stroma-03.

License: **Apache-2.0** (see `LICENSE-APACHE` at the root), so clients and capabilities
can use them under any license. The event namespace is `me.organyzm.stroma` for now
(one constant, `EVENT_NS`, renamed before publication).
