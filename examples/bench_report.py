#!/usr/bin/env python3
"""Render `men bench run` JSON results (+ optional eval JSON) into docs/BENCHMARKS.md."""
import json, sys

def s(x):
    return f"p50 {x['p50']} · p95 {x['p95']} · p99 {x['p99']} · max {x['max']} (n={x['n']})"

def section(name, v):
    o = [f"\n## Korpus {name}\n"]
    c = v["corpus"]
    o.append(f"- fajlova (pregledano): **{c['files_walked']}**, veličina {c['bytes']/1e6:.1f} MB, ponavljanja: {v['repetitions']}\n")
    o.append(f"- komande: `{v['commands']}`\n\n")
    o.append("| Merenje | Rezultat | Cilj |\n|---|---|---|\n")
    h = v["hook_process_ms"]
    rows = [
        ("Cold start (prvi `men status`)", f"{v['cold_start_ms']} ms", ""),
        ("Warm start `men status`", s(v["warm_start_status_ms"]) + " ms", ""),
        ("Ceo hook proces: PostToolUse(Write) + snapshot fajla + trajni ACK", s(h["post_tool_use_write_capture"]) + " ms", "p95 < 50 ms"),
        ("Ceo hook proces: UserPromptSubmit (+ delta recall)", s(h["user_prompt_submit"]) + " ms", "p95 < 50 ms"),
        ("Hook u neinicijalizovanom direktorijumu (no-op)", s(h["uninitialized_dir_noop"]) + " ms", ""),
        ("Trajni ACK u procesu (commit, WAL, FULL, F_FULLFSYNC)", s(v["durable_ack_in_process"]) + " ms", ""),
        ("Tačan lookup simbola (u procesu)", s(v["exact_symbol_lookup_ms"]["in_process"]) + " ms", "p95 < 50 ms"),
        ("Tačan lookup simbola (ceo CLI proces)", s(v["exact_symbol_lookup_ms"]["cli_process"]) + " ms", ""),
        ("Tačnost prvog rezultata (exact symbol)", v["exact_symbol_lookup_ms"]["first_result_accuracy"], ""),
        ("Lexical recall top-10 (u procesu)", s(v["lexical_recall_ms"]["full_top10_in_process"]) + " ms", "p95 < 150 ms"),
        ("Prvi rezultat lexical (u procesu)", s(v["lexical_recall_ms"]["first_result_in_process"]) + " ms", ""),
        ("Vreme do pretraživosti posle izmene 1 fajla (hook + drain + search, 3 procesa)", s(v["time_to_searchable_after_edit_ms"]) + " ms", ""),
        ("Početni sken (snapshot svih dozvoljenih fajlova)", f"{v['initial_scan']['wall_ms']} ms · {v['initial_scan']['files_per_s']} fajlova/s · {v['initial_scan']['mb_per_s']} MB/s", ""),
        ("Početni indeks (FTS + trigram + tree-sitter)", f"{v['initial_index']['wall_ms']} ms · {v['initial_index']['objects']} objekata · {v['initial_index']['symbols']} simbola · {v['initial_index']['objects_per_s']} obj/s", ""),
        ("Idle CPU worker-a (10 s)", f"{v['worker_idle_cpu_percent']} %", ""),
        ("Peak RSS (najveći proces)", f"sken {v['peak_rss_kb']['scan']} KB · indeks {v['peak_rss_kb']['index_and_after']} KB", ""),
        ("Deduplikacija objekata", f"{v['dedup']['current_files_with_content']} fajlova → {v['dedup']['distinct_objects']} objekata", ""),
        ("Disk", f"MEN_HOME {v['disk']['men_home_bytes']/1e6:.0f} MB (baza {v['disk']['db_bytes']/1e6:.0f} MB, objekti {v['disk']['objects_bytes']/1e6:.0f} MB) · amplifikacija {v['disk']['amplification_vs_corpus']}×", ""),
    ]
    for a, b, t in rows:
        o.append(f"| {a} | {b} | {t} |\n")
    o.append("\nČetiri sesije šalju hookove tokom početnog skena (svaka 25 PostToolUse):\n\n")
    for c in v["concurrent_4_sessions_during_initial_scan"]:
        o.append(f"- sesija {c['session']}: {s(c['hook_ms'])} ms" + (f" · paralelni drugi sken preskočen (lock): {c['parallel_scan_skipped_locked']}" if c.get("parallel_scan_skipped_locked") is not None else "") + "\n")
    return "".join(o)

def main():
    env = None
    parts = []
    evalv = None
    for arg in sys.argv[1:]:
        name, path = arg.split("=", 1)
        v = json.load(open(path))
        if name == "eval":
            evalv = v
            continue
        env = v["environment"]
        parts.append(section(name, v))
    o = ["# Merenja\n\nSva merenja su stvarna, izvršena komandama navedenim ispod. Ništa nije procenjeno.\n\n## Okruženje\n\n"]
    for k, val in env.items():
        o.append(f"- {k}: {val}\n")
    o.append("\nNapomena: korpusi i skladišta su na `/Volumes/WORK` (eksterni USB APFS SSD). Hook latencija uključuje pokretanje procesa.\n")
    o += parts
    if evalv:
        v = evalv
        o.append(f"\n## Kvalitet pretrage — skup pitanja v{v['dataset_version']} (`tests/eval/dataset-v{v['dataset_version']}.json`)\n\n")
        o.append(f"{v['questions']} pitanja ({v.get('positive_questions', v['questions'])} sa poznatim odgovorom"
                 + (f", {v['negatives']['n']} negativnih na koja ne sme da stigne samouveren odgovor" if 'negatives' in v else "") + "). "
                 "Baseline = prost FTS (bm25, bez proširenja, namere i autoriteta).\n\n")
        o.append("| Metrika | MEN (leksički) | Prost FTS |\n|---|---|---|\n")
        if 'recall_at_1' in v:
            o.append(f"| Recall@1 | **{v['recall_at_1']['men_lexical']}** | {v['recall_at_1']['plain_fts_baseline']} |\n")
        o.append(f"| Recall@5 | **{v['recall_at_5']['men_lexical']}** | {v['recall_at_5']['plain_fts_baseline']} |\n")
        if 'mrr' in v:
            o.append(f"| MRR | **{v['mrr']['men_lexical']}** | {v['mrr']['plain_fts_baseline']} |\n")
        if 'negatives' in v:
            n = v['negatives']
            o.append(f"| Negativna pitanja tačno (bez lažnog pogotka) | **{n['men_correct']}** | {n.get('baseline_correct','—')} |\n")
        o.append(f"| Tačan simbol na 1. mestu | {v['exact_symbol_first_result']} | — |\n")
        o.append(f"| Zastarela činjenica prikazana kao aktivna | {v['stale_fact_shown_as_active']} | — |\n")
        if 'stale_ranked_above_current' in v:
            x = v['stale_ranked_above_current']
            o.append(f"| Zastarela verzija iznad važeće (n={x['n']}) | {x['men_lexical']} | {x['plain_fts_baseline']} |\n")
        if 'wrong_worktree' in v:
            x = v['wrong_worktree']
            o.append(f"| Pogrešan worktree iznad odgovora (n={x['n']}) | {x['men_lexical']} | {x['plain_fts_baseline']} |\n")
        o.append(f"| Iskorišćen kontekst (tokena, procena) | {s(v['context_tokens_used'])} | — |\n")
        hq = v["handoff"]
        o.append(f"\nHandoff: otvorene stavke prenete {hq['open_items_carried']}, otkrivene promene {hq['changes_detected']}, tvrdnje sa validnim dokazom {hq['evidence_ids_valid']}, {hq['tokens']} tokena.\n")
        if 'per_kind' in v:
            o.append("\nPo vrsti pitanja (Recall@1 / Recall@5 / MRR):\n\n| Vrsta | n | MEN | Prost FTS |\n|---|---|---|---|\n")
            for k, x in sorted(v['per_kind'].items()):
                m, bl = x['men'], x['baseline']
                o.append(f"| {k} | {x['n']} | {m['recall_at_1']} / {m['recall_at_5']} / {m['mrr']} | {bl['recall_at_1']} / {bl['recall_at_5']} / {bl['mrr']} |\n")
            o.append("\n`heldout` su pitanja napisana posle zamrzavanja leksikona i rangiranja — jedini pošten pokazatelj generalizacije. "
                     "Ostale vrste su precenjene utoliko što je leksikon proširivan uz poznavanje tih pitanja.\n")
        o.append(f"\nSemantički režim: {v['semantic_mode']}. Skup je sintetički; promašaji su navedeni u STATUS.md.\n")
    open("docs/BENCHMARKS.md", "w").write("".join(o))

main()
