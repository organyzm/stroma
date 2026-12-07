# bench

End-to-end test bench, run on the VPS (no Docker on the development machine): its own compose
project next to Organyzm's, `*.stroma.build.organyzm.me`, accounts Alice (owner), Bob (member),
Carla (guest), Dan (no role), Eve (agent), and a reset button. One bench active at a time (lock
shared with Organyzm). Each chantier adds its series here.

Federation and encrypted rooms are designed for but not tested yet: no series covers them
until it is asked for.
