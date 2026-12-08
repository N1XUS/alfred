import { TopBar } from "../components/TopBar.tsx";
import { Hero } from "../components/Hero.tsx";
import { Ask } from "../components/Ask.tsx";
import { House } from "../components/House.tsx";
import { Heating } from "../components/Heating.tsx";
import { Presence } from "../components/Presence.tsx";
import { Brief } from "../components/Brief.tsx";
import { Privacy } from "../components/Privacy.tsx";
import { Integrations } from "../components/Integrations.tsx";
import { Specs } from "../components/Specs.tsx";
import { Faq } from "../components/Faq.tsx";
import { Install } from "../components/Install.tsx";
import { Footer } from "../components/Footer.tsx";

export const head = { title: "Alfred: a home that runs itself, privately" };

export default function Home() {
  return (
    <>
      <TopBar />
      <main>
        <Hero />
        <Ask />
        <House />
        <Heating />
        <Presence />
        <Brief />
        <Privacy />
        <Integrations />
        <Specs />
        <Faq />
        <Install />
      </main>
      <Footer />
    </>
  );
}
