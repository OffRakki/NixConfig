---
name: finances
description: Manage Lucky's personal finance Google Spreadsheet ("gastos"), Firefly III sync, 3-bucket monthly budget tracking, installment filtering, and tab layout conventions.
---

# Personal Finances (`gastos` Spreadsheet + Firefly III)

Use this skill alongside `firefly`, `gdrive`, and `gsheets` whenever working on Lucky's personal finance spreadsheet, syncing transactions/subscriptions between Firefly III and Google Sheets, or updating budget tracking and layout.

## Source of Truth & Sync Priority

- **Primary source of truth:** The `gastos` Google Spreadsheet is the **source of truth** and the primary focus to maintain, keep accurate, and keep working cleanly.
- **Bidirectional accuracy:** Both **Firefly III** and the **`gastos` spreadsheet** must stay in sync with accurate data across transactions, recurring subscriptions, 3-bucket budgets, `Parcelado` tags, real-world account balances, and open credit card bills. When they diverge, reconcile Firefly III to match the spreadsheet (unless Lucky specifies otherwise).

## Privacy & Discovery

- **Never hardcode** the spreadsheet ID, personal balances, real monetary caps, account numbers, or private bill details in NixConfig or skills.
- Resolve the spreadsheet ID dynamically at runtime via `gdrive`:

```bash
gdrive files search --query "name = 'gastos' and mimeType = 'application/vnd.google-apps.spreadsheet' and trashed = false"
```

- Read/write the sheet via `gsheets` (`gsheets readonly read`, `gsheets mutate batch`, `gsheets mutate raw-batch`).
- Keep Firefly III and the spreadsheet in sync whenever adding, editing, or deleting transactions or recurring subscriptions (load `firefly` for Firefly III API details).

## Spreadsheet Architecture

Design rules: **visual, clean, scannable, no charts** (prefer KPI cards, color-coded status pills, conditional formatting, and `REPT` progress bars). Keep `Inter` font, `R$` currency format (`"R$" #,##0.00`), and hidden gridlines on dashboard tabs.

### `Resumo` (Dashboard)

- **Hero & Selector (`Rows 1–6`)**:
  - `B2`: editable `Mês em foco` (`YYYY-MM` text) — drives all monthly metrics across the dashboard.
  - 4 KPI cards: `Patrimônio Líquido`, `Gasto no Mês`, `Restante da Meta`, `Assinaturas / Mês`.
- **`PATRIMÔNIO & CONTAS` (`A8:E18`) & `FATURAS EM ABERTO` / `MÊS EM FOCO` (`G8:K11`)**:
  - Editable real-world cash balances (`B9:B12`, bank accounts + cofrinhos) and open credit card bills (`H9:H10`) highlighted in soft blue.
  - Investment rows (`B13:B15`), their `Detalhes` (`E13:E16`), and `Total Investido (RF + RV)` (`H16:K16`) link dynamically to the `Investimentos` tab via `SUMIFS` / direct formulas (never overwrite with hardcoded values).
  - Auto-computed Gross Assets (`B16`), Open Bills (`B17`), Net Worth (`B18`), and monthly cashflow (`K9:K11`).
- **`LIQUIDEZ & COMPROMISSOS` (`G13:K20`)**:
  - Liquidity breakdown (`Contas + Cofrinhos`, `Saldo Livre pós-Faturas`, `Total Investido`)
  - Monthly 3-bucket breakdown (`Parcelado no Mês`, `Gastos Fixos (Assinaturas)`, `Gastos a Mais (Avulsos)`)
  - `Parcelas Futuras` (scheduled future installments)
- **`METAS DO MÊS (3 BALDES)` (`A22:E26`) & `COMPOSIÇÃO & PROGRESSO DA META` (`G22:K26`)**:
  - Dedicated 3-bucket target card with editable blue monthly caps (`B23:B25`) for Fixed, Installments, and Extra/Leisure spending, live `Gasto`, `Restante`, `Dentro da meta` / `Acima da meta` pills, and `REPT("█", ...)` progress bars.
- **`GASTOS POR CATEGORIA` (`A28:E40`) & `PANORAMA MENSAL` (`G28:K40`)**:
  - Category totals for the focused month vs overall, and multi-month timeline against the monthly cap.

### `Lançamentos` (Master Ledger)

- **Frozen Rows 1–4** (kept above the Basic Filter so filtering never hides controls):
  - **Row 1**: `Ano` dropdown (`C1`), `Limpar filtro` checkbox (`E1`), live visible sum `=SUBTOTAL(109,E5:E)` (`G1`), and visible item count `=SUBTOTAL(103,A5:A)` (`H1`).
  - **Rows 2–3**: 12 clickable month checkboxes (`A3:L3`, labels `'01 Jan`..`'12 Dez` in `A2:L2`) backed by a bound `onEdit(e)` Apps Script that mutates the main table's Basic Filter on `Parcelado` (col 7) and `Mês` (col 11).
  - **Row 4**: Table headers (`Data`, `Descrição`, `Categoria`, `Tipo`, `Valor`, `Status`, `Parcelado`, `Destino`, `Assinatura`, `Observações`, `Mês`, `Valor Líquido`, `Orçamento`, `ID`) with Basic Filter starting at `A4:N503`.
- **Header-row `ARRAYFORMULA`s**:
  - `F4` (`Status`): `Realizado` vs `Futuro` based on `TODAY()`.
  - `K4` (`Mês`): `TEXT(A5:A,"yyyy-mm")`.
  - `L4` (`Valor Líquido`): signed amount (`-E` for `Saída`, `+E` for `Entrada`).
- **Dropdowns**: `Categoria`, `Tipo`, `Parcelado` (`Sim`/`Não`), `Orçamento`.

### `Assinaturas` (Subscriptions)

- Frozen Row 1 summary bar (`SUMIF` active monthly total, `*12` annual total, `COUNTIF` active count).
- Row 3 headers; Rows 4+ recurring subscriptions.

### `Orçamento` (Budget)

- Monthly cap and category overview referenced by `Resumo`.

### `Investimentos` (Portfolio — Ghostfolio Parity)

- Mirrors Ghostfolio holdings and trade history (`HISTÓRICO DE ORDENS` in `A23:H100`).
- `POSIÇÕES ATUAIS` (`A10:K16`) rolls up quantities and cost basis via `SUMIF` from the orders table, computes live B3 prices via `=IFERROR(GOOGLEFINANCE("BVMF:"&ticker,"price"), <fallback>)`, and highlights manual fixed-income values (`G10`) and estimated CDB IR (`B18`) in soft blue.
- Feeds `Resumo!B13:B15`, `E13:E16`, and `H16:K16` automatically.

### `VR` Tab — Strict Read-Only Values Rule

- **Never modify values, formulas, or table data on the `VR` tab** unless Lucky explicitly asks to change its data.
- Visual/formatting-only updates are allowed when requested.

## Transaction Categorization Rules

Apply these rules consistently whenever logging or reconciling transactions across `gastos` and Firefly III:

### 1. Transaction Type (`Tipo` / Destination Tab)

- **`Saída` (Firefly `withdrawal`)** → Log in `Lançamentos`. Any real expense leaving Lucky's accounts (purchases, bills, subscriptions, installments, gifts, fees).
- **`Entrada` (Firefly `deposit`)** → Log in `Lançamentos`. Income, reimbursements, refunds, cashbacks, or dividends credited to cash accounts.
- **Internal Transfers (own accounts / cofrinhos / paying a credit card bill)** → Do **not** log as `Saída` in `Lançamentos` (avoids double-counting spending). In Firefly III, record as a `transfer` between asset/`ccAsset` accounts.
- **Investment Trades & Contributions (stocks, ETFs, FIIs, CDBs)** → Log in **`Investimentos` (`HISTÓRICO DE ORDENS`)** and **Ghostfolio** (not as a `Saída` expense in `Lançamentos`).

### 2. Expense Category (`Categoria` — Exact Spelling Required)

Always pick from the **10 existing categories** (never invent new ones without asking, and preserve exact spelling including no accent on `Saude` so `Resumo` `SUMIFS` matches):

| Category | Use for |
| --- | --- |
| `Assinaturas` | Recurring digital, telecom, streaming, cloud, AI, and membership plans |
| `Comida` | Meals, groceries, supermarkets, delivery (iFood), restaurants, coffee/bakery |
| `Sobremesa` | Sweets, desserts, ice cream, açaí, candy |
| `Carro` | Fuel, parking, tolls, maintenance, car wash, automotive fees/docs |
| `Estudo` | Courses, books, tuition, certifications, educational materials/tools |
| `Saude` | Pharmacy, medical/dental visits, exams, therapy, health/fitness supplies |
| `Higiene` | Personal care, toiletries, haircut/barber, cosmetics, grooming items |
| `Lazer` | Entertainment, outings, cinema, bars, games, hobbies, trips, events |
| `Tech` | Electronics, hardware, peripherals, one-off software, homelab/3D printing parts |
| `Extra` | Gifts, donations, miscellaneous or unexpected one-offs that don't fit the 9 above |

### 3. 3-Bucket Spending Classification (`Parcelado`, `Assinatura`, `Orçamento`)

All monthly summaries on `Resumo` split `Tipo = "Saída"` rows in `Lançamentos` into three mutually exclusive buckets that sum exactly to `Gasto no Mês`. Follow this decision order:

1. **Parcelados** (`Gastos Parcelados`): Installment purchase (`N/M` in description or explicitly split across months) → set `Parcelado = "Sim"`, tag `Parcelado` in Firefly III, and log each monthly installment `1/N..N/N` on its billing month so `Status` (`Realizado`/`Futuro`) and `Parcelas Futuras` stay accurate.
2. **Gastos Fixos (Assinaturas)**: Not an installment (`Parcelado = "Não"`) AND recurring subscription/fixed plan (`Assinatura <> ""`) → fill the `Assinatura` column and assign to the fixed-costs budget in Firefly III.
3. **Gastos a Mais (Avulsos / Lazer e Extras)**: Not an installment (`Parcelado = "Não"`) AND one-off/variable (`Assinatura = ""`) → leave `Assinatura` blank and assign to the extra/leisure budget in Firefly III.

### 4. Default Payment Method (Credit Card)

- **Default to Credit Card (`Cartão Lucky`):** Unless Lucky explicitly specifies PIX, debit, cash, or `Cartão Deby`, assume new expenses were paid on credit on **`Cartão Lucky`**.
- Whenever logging a credit card expense (or the current month's `1/N` installment), automatically increment the corresponding open card bill in **both** `Resumo` (`FATURAS EM ABERTO`) and the matching `ccAsset` account in Firefly III.
- PIX/debit purchases are rare — Lucky will explicitly mention when a purchase is PIX/debit (in which case deduct from the bank account instead of bumping the credit card bill).

## Sync & Reconciliation Rules

- **Dual-write:** When logging new expenses, updating balances/bills, changing caps, or deleting mistakes, update both the `gastos` spreadsheet (source of truth) and Firefly III so both stay accurate and aligned.
- **Divine Codex tracking (Obsidian):** Keep durable finance context, payment plans, Lumis shared-equipment splits/reimbursements, architectural changes, and session summaries tracked in Ciel's Obsidian vault under `Maps/Personal_Finances_Map.md` (load `ciel-brain` before reading/writing; use `_` in filenames, zero spaces, and keep indexes linked).
- **3-bucket alignment in Firefly III:** Assign every withdrawal to its matching 3-bucket budget (`Gastos Fixos (Assinaturas)`, `Gastos Parcelados`, or `Gastos a Mais (Lazer/Extras)`), tag installment rows with `Parcelado`, and point active recurrences to the fixed-costs budget.
- **Firefly recurrences:** `POST /api/v1/recurrences` requires `destination_id` (not just `destination_name`) and `transactions[0].bill_id` to link to a bill.
- **Month spending vs open card bills:** Expect a gap between `Gasto no Mês` and open credit card statements due to billing-cycle overlap (prior-month charges on the current statement) and payment-method mix (PIX/debit vs credit card).

## Ghostfolio (Investments Tracker)

- **Endpoint:** `http://localhost:3333` (REST API `/api/v1/`, built-in MCP `/mcp`).
- **Auth:** Exchange `/run/secrets/ghostfolioSecurityToken` (`sops.secrets.ghostfolioSecurityToken`, owner `rakki`) via `POST http://localhost:3333/api/v1/auth/anonymous` with `{"accessToken": "<token>"}` to get a short-lived `authToken` JWT, then send `Authorization: Bearer <authToken>`.
- **Brazilian market tickers:** B3 stocks, FIIs, and ETFs resolve through Yahoo Finance with the `.SA` suffix (`GET /api/v1/symbol/lookup?query=<TICKER>`). Fixed-income holdings without public quotes use manual/custom assets.
- **Sync discipline:** Keep investment balances and positions aligned with the `gastos` spreadsheet (source of truth).

## Google Sheets API & CLI Gotchas

- **Inserting rows at the top of `Lançamentos` (Row 5):** Inserting a row at `startIndex: 4` (Row 5) causes Google Sheets to shift every `5:` range reference in `Lançamentos` header `ARRAYFORMULA`s (`F4`, `K4`, `L4`), `SUBTOTAL`s (`G1:H1`), and `Resumo`/`Orçamento` formulas from `5:` to `6:`, silently excluding the new Row 5. Prefer appending at the bottom of `Lançamentos` (zero formula shifts), or immediately re-anchor shifted `6:` references back to `5:` and verify totals.
- **Native Sheets date serials in `raw-batch` `updateCells`:** Writing dates as `stringValue` (`"2026-11-22"`) breaks `TODAY()` comparisons in `Lançamentos!F4` (`Status` treats any text string as `> TODAY()`, marking realized rows `Futuro`). Always write dates as Sheets serial numbers `(date - 1899-12-30).days` with `numberFormat` `DATE` (`yyyy-mm-dd`).
- **Active Basic Filter + `copyPaste`:** `copyPaste` fails with `400` when the target range contains filtered-out rows; use `repeatCell` for formatting new rows instead.

- **`en_US` locale date auto-parsing**: Always prefix `YYYY-MM` and short month labels (`'01 Jan`, `'03 Mar`, `'06 Jun`, `'07 Jul`, `'11 Nov`, `'2026-11`) with `'` and format cells as `TEXT`, or `USER_ENTERED` parses them as dates and breaks `SUMIFS` against `TEXT(A5:A,"yyyy-mm")`.
- **Conditional formatting API**: Use `NUMBER_GREATER_THAN_EQ` (not `NUMBER_GREATER_OR_EQUAL`). Delete stale rules before re-applying to avoid stacking duplicates.
- **Native typed Tables**: Typed Tables block `setDataValidation`; removing a table with `deleteTable` wipes its cells, so rewrite data immediately afterward.
- **Filtered rows**: Never `mergeCells` across rows inside an active `BasicFilter`. Keep interactive controls in frozen rows above the filter range.
- **`gsheets` CLI `insertDimension`**: `startIndex: 0` can be dropped by Go `omitempty`; to insert above row 1, insert at `startIndex: 1` and `copyPaste` row 1 down.
- **Image export**: `gsheets readonly export --format png` requires `pdftoppm` (`nixpkgs#poppler-utils`) in `PATH`.
