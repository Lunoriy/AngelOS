# AngelOS! — User-Manager, root, Home und fly (sudo)

Stand: 20. November 2026. Implementiert in `kernel/src/users.rs`, mit
Prozess-Credentials in `kernel/src/process.rs`, Syscalls 12/13 und der
Ring-3-Anwendung `user/id.c`.

## Kurzfassung

AngelOS hat jetzt eine **Linux-ähnliche Benutzerverwaltung mit echten,
persistenten Home-Verzeichnissen**:

- `root` mit UID/GID 0 und Home `/root`
- `angel` mit UID/GID 1000 und Home `/home/angel`
- `useradd`, `userdel`, `passwd`, `users`
- `whoami`, `id`, `home`
- `su` und `fly` (dem `sudo`-Alias) mit maskierter Passworteingabe
- Passwort-Manager: Ändern, Sperren (`-l`), Entsperren (`-u`) und Status (`-s`)

Das ist **kein vollständiges Linux-Benutzersystem**, aber Konten, Passwort-Tags,
UID/GID, Lock-Status und Homes werden auf der `AngelData`-Partition gespeichert
und beim Boot wiederhergestellt. `mkdir`/`rmdir` in den Homes überleben ebenfalls
Reboots. Es gibt keinen Login-Prompt, kein PAM und keine Dateiinhalte. Die
Boot-Shell startet als `root`.

## Konten

| Konto | UID | GID | Home | Shell | Startpasswort |
| --- | ---: | ---: | --- | --- | --- |
| `root` | 0 | 0 | `/root` | `/bin/angel` | `angelos` |
| `angel` | 1000 | 1000 | `/home/angel` | `/bin/ush` | `angel` |

Neue Konten werden mit `useradd` **gesperrt** angelegt und erhalten die nächste
freie UID ab 1001. Erst `passwd <name>` setzt ein Passwort und entsperrt das
Konto. `useradd`, `userdel`, `passwd` und Lock/Unlock schreiben die Tabelle auf
`AngelData`; nach einem Reboot zeigt `users` denselben Stand. Ohne Datenpartition
bleibt die Tabelle RAM-only.

## Shell-Kommandos

```text
users [list|test]     Konten, UID/GID, echte Homes, Invarianten
whoami                aktueller Shell-Account
id                    uid=... gid=...
home                  Home-Pfad des aktuellen Accounts
useradd <name>        neues gesperrtes Konto (nur root)
userdel <name>        Konto entfernen (nur root; root ist geschützt)
passwd [user]         Passwort setzen; ohne Argument das eigene Konto
passwd -s [user]      Status: locked/unlocked und Passwort gesetzt?
passwd -l <user>      Konto sperren (nur root; root ist geschützt)
passwd -u <user>      Konto entsperren (nur root; nur mit gesetztem Passwort)
su [user]             Shell-Identität wechseln (Ziel ohne Argument: root)
fly <command>         ein Shell-Kommando als root ausführen (sudo)
sudo <command>        Kompatibilitätsalias für fly
```

`user run <name>` startet ein Ring-3-Image mit den UID/GID des aktuellen
Shell-Accounts. Ein von dort per Syscall gestartetes Kind erbt diese Credentials.
`user run id` gibt sie im Ring 3 aus.

## Rechtegrenze

Die Shell läuft im Kernel, aber ihre Login-Identität steuert die
Administrationsbefehle:

- `useradd`, `userdel`, `reboot`, `shutdown`, `halt`, `poweroff` und `fault`
  sind root-only.
- `passwd` darf ein normaler Benutzer nur für sich selbst aufrufen; root darf
  jedes Konto ändern. `-l`, `-u` und Statusänderungen an fremden Konten sind
  root-only; root selbst kann nicht gesperrt werden.
- `su` verlangt außerhalb von root das Passwort des Zielkontos; root kann ohne
  Passwort wechseln.
- `fly` verlangt das Passwort des aktuellen Benutzers und führt genau ein
  Shell-Kommando mit root-Identität aus; danach wird die vorherige Identität
  wiederhergestellt. `sudo` ist nur ein Alias auf denselben Prüfpfad.

Das ist eine **Shell-Richtlinie**, keine allgemeine Kernel-Capability. Es gibt
noch keine Dateioperationen, für die der Kernel UID/GID prüfen müsste. Die
UID/GID-Werte sind dennoch echte Prozessfelder und werden an Ring-3-Prozesse
sowie an Syscall-Spawns vererbt.

## Passwörter

Passwörter werden nicht im Klartext gespeichert, sondern als gesalzener
64-Bit-Tag (FNV-1a) verglichen. Die Eingabe wird mit `*` maskiert und landet
nicht in der Shell-Historie. Ein Konto kann gesperrt sein; ohne gesetztes
Passwort lässt es sich nicht entsperren, damit ein leeres Passwort niemals
durch `passwd -u` aktiviert wird.

**Wichtig:** FNV-1a ist kein Passwort-Hash und kein speicherharter KDF. Der
Credential-Store ist ein Prototyp für den User-Manager, keine belastbare
Sicherheitsgrenze. Für echte Sicherheit braucht es einen langsamen,
kryptografischen Passwort-Hash, einen gegen Offline-Angriffe geschützten Store
und eine Policy für Boot-/Login-Versuche. Der aktuelle Store ist persistent,
aber nicht verschlüsselt oder gehärtet.

## Syscalls

| Nummer | Name | Rückgabe |
| ---: | --- | --- |
| 12 | `getuid` | UID des aktuellen Prozesses |
| 13 | `getgid` | GID des aktuellen Prozesses |
| 14 | `proc_list` | Prozess-Snapshot inkl. UID/GID (M5.1, `ps`) |

`user/id.c` nutzt `getuid`/`getgid`. Der Test startet `user run id` als root und
als `bob` und prüft `uid=0` bzw. `uid=1001` im Ring 3.

## Verifizierte Evidenz (QEMU/OVMF)

```text
ANGEL USER MANAGER  persistent account store; real VFS home directories
[users] account   root uid=0 gid=0 home=/root shell=/bin/angel state=root
[users] account   angel uid=1000 gid=1000 home=/home/angel shell=/bin/ush state=user
[users] self-test 20 checks, 0 failures: PASS
[users] id        uid=0(root) gid=0(root)
[users] switch    root -> angel uid=1000 gid=1000 home=/home/angel
[users] sudo      authentication failed for angel
[users] fly       authenticated angel; executing as root
[users] passwd    root: unlocked, password set
[users] useradd   bob uid=1001 gid=1001 home=/home/bob shell=/bin/ush
[users] passwd    bob updated
[users] passwd    bob: unlocked, password set
[users] switch    angel -> bob uid=1001 gid=1001 home=/home/bob
angel-id: uid=1001 gid=1001 ring=3
[users] switch    bob -> root uid=0 gid=0 home=/root
[users] userdel   bob uid=1001 removed
```

- `users test`: **20/20 PASS** auf 2 vCPUs.
- Gesamtsuite mit C++/Rust/Python-Subset und `user parallel`: **193 Assertions,
  2 vCPUs PASS** (`build/serial.log`).

## Bewusste Grenzen

- Konten sind nur so dauerhaft wie die `AngelData`-Partition; ohne sie RAM-only.
- Der Passwort-Tag ist ein gesalzener FNV-1a-Prototyp, kein sicherer Hash.
- Homes sind echte, persistente VFS-Verzeichnisse; es gibt aber kein `chown`
  auf Dateien, keine Dateiinhalte und kein vollständiges Dateisystem.
- Keine Login-Sitzung, kein `login`, kein PAM, kein `/etc/passwd`, kein `/etc/shadow`.
- Keine Gruppenverwaltung, kein `usermod`, kein `groups`, kein Set-UID.
- Passwort-Tag ist ein Prototyp, kein sicherer Passwort-Hash; es gibt keine
  Rate-Limit-/Lockout-Policy gegen Online-Raten und keinen Schutz des
  persistenten Stores gegen Offline-Angriffe.
- Root-only-Gating ist Shell-Policy; beliebiger Kernel-Code umgeht sie. `fly`
  ist kein vollständiges sudo und bietet keine Capability-Trennung.
- Keine physische Hardware verifiziert; alles ist QEMU/OVMF.
