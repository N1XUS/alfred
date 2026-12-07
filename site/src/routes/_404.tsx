export const head = { title: "Not found · Alfred" };

export default function NotFound() {
  return (
    <main class="wrap grid min-h-dvh place-content-center text-center">
      <h1 class="t-h2">Nothing here.</h1>
      <p class="t-lead mx-auto mt-4">This page does not exist.</p>
      <p class="mt-8">
        <a href="/" class="font-medium text-accent underline underline-offset-4">
          Back to Alfred
        </a>
      </p>
    </main>
  );
}
