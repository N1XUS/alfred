/* Fake libvosk for tests: same C API, no speech recognition.
 * The audio carries its own transcript: "\1\1SAY " + UTF-8 text + "\1\1" anywhere in the stream.
 * Like the real engine with a grammar, words outside it come back as [unk].
 * "CRASH" aborts, "HANG" never answers. Model dir: am/final.mdl must exist; vocab.txt = known words. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

typedef struct { char *vocab; } Model;
typedef struct { char *grammar; char *pcm; size_t len; char *out; } Rec;

static char *slurp(const char *dir, const char *name) {
  char path[4096];
  snprintf(path, sizeof path, "%s/%s", dir, name);
  FILE *f = fopen(path, "rb");
  if (!f) return NULL;
  fseek(f, 0, SEEK_END);
  long n = ftell(f);
  rewind(f);
  char *b = malloc(n + 3);
  b[0] = '\n';
  size_t k = fread(b + 1, 1, n, f);
  b[k + 1] = '\n';
  b[k + 2] = 0;
  fclose(f);
  return b;
}

static int has(const char *hay, char pre, const char *w, size_t n, const char *post) {
  for (const char *p = hay; (p = strstr(p, w)); p++)
    if ((p[-1] == pre || p[-1] == ' ') && (p[n] == ' ' || strchr(post, p[n]))) return 1;
  return 0;
}

void vosk_set_log_level(int l) { (void)l; printf("noise on stdout\n"); fflush(stdout); }
Model *vosk_model_new(const char *dir) {
  char *m = slurp(dir, "am/final.mdl");
  if (!m) return NULL;
  free(m);
  Model *r = calloc(1, sizeof *r);
  r->vocab = slurp(dir, "vocab.txt");
  return r;
}
int vosk_model_find_word(Model *m, const char *w) {
  if (!m->vocab) return 1;
  size_t n = strlen(w);
  return n && has(m->vocab, '\n', w, n, "\n") ? 1 : -1;
}
Rec *vosk_recognizer_new_grm(Model *m, float rate, const char *g) {
  (void)m; (void)rate;
  Rec *r = calloc(1, sizeof *r);
  r->grammar = strdup(g);
  return r;
}
void vosk_recognizer_free(Rec *r) { free(r->grammar); free(r->pcm); free(r->out); free(r); }
void vosk_recognizer_reset(Rec *r) { free(r->pcm); r->pcm = NULL; r->len = 0; }
void vosk_recognizer_set_words(Rec *r, int w) { (void)r; (void)w; }
int vosk_recognizer_accept_waveform(Rec *r, const char *d, int n) {
  r->pcm = realloc(r->pcm, r->len + n + 1);
  memcpy(r->pcm + r->len, d, n);
  r->len += n;
  return 0;
}
const char *vosk_recognizer_result(Rec *r) { (void)r; return "{\"text\":\"\"}"; }
const char *vosk_recognizer_final_result(Rec *r) {
  char text[2048] = "";
  for (size_t i = 0; i + 6 < r->len; i++)
    if (!memcmp(r->pcm + i, "\1\1SAY ", 6)) {
      size_t j = 0;
      for (i += 6; i < r->len && r->pcm[i] != 1 && j < sizeof text - 1; i++) text[j++] = r->pcm[i];
      text[j] = 0;
      break;
    }
  if (!strcmp(text, "CRASH")) abort();
  if (!strcmp(text, "HANG")) for (;;) pause();
  char words[4096] = "", res[8192] = "";
  for (char *w = strtok(text, " "); w; w = strtok(NULL, " ")) {
    int ok = has(r->grammar, '"', w, strlen(w), "\"");
    char one[600];
    snprintf(one, sizeof one, "%s{\"conf\":%s,\"word\":\"%s\"}", *res ? "," : "", ok ? "0.97" : "0.5", ok ? w : "[unk]");
    strcat(res, one);
    if (*words) strcat(words, " ");
    strcat(words, ok ? w : "[unk]");
  }
  free(r->out);
  r->out = malloc(13000);
  snprintf(r->out, 13000, "{\"result\":[%s],\"text\":\"%s\"}", res, words);
  return r->out;
}
