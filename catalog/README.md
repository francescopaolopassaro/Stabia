# Catalogo Free Router

Provider e modelli gratuiti, fuori dal binario: si aggiornano senza ricompilare.

- `providers.json` – i provider (indirizzo, registrazione, note)
- `models.json` – i modelli, con posizioni e limiti
- `index.json` – versione e hash SHA-256 degli altri due file

L'app legge queste cartelle e usa quella con la versione più alta (a parità vince la prima):

1. `~/.stabia/freerouter/catalog` – dove scrive l'aggiornamento automatico
2. `catalog/` accanto all'eseguibile – quella da distribuire con l'app

Con `STABIA_CATALOG_DIR` si usa solo la cartella indicata. Un file modificato viene riletto
al primo uso successivo, senza riavviare; se non è valido resta in uso l'ultimo catalogo buono.

Il catalogo pubblicato sta in <https://github.com/francescopaolopassaro/kodinn-agent>, cartella
`catalog/`; se in locale non ce n'è nessuno, l'app lo scarica da lì.

Per pubblicare un aggiornamento scaricabile: alzare `version` e aggiornare gli hash in
`index.json`. L'indirizzo di scaricamento si cambia con `KODINN_FREEROUTER_CATALOG_URL`.
