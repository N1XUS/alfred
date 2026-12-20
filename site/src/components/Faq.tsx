import { Icon } from "@rivetjs/kit/icon";
import { ChevronDown } from "lucide";
import { Accordion } from "@rivetjs/ui/accordion";

const faqs = [
  {
    q: "Do I need the cloud?",
    a: "No. Alfred runs on your own network and controls most devices directly. You can use it without any account. The assistant needs an AI model: a cloud provider, or a local Ollama model if you want everything to stay at home.",
  },
  {
    q: "What does a cloud AI provider see?",
    a: "Your message, the conversation so far, how many devices of each kind you have, and whatever the assistant looks up to answer, such as the state of your kitchen lights. Device names, states and habits are not sent along by default. Each answer lists what was looked up and who received it. With a local model nothing leaves your home.",
  },
  {
    q: "Which AI providers work?",
    a: "Claude, OpenAI and local models through Ollama. You add your own key or point Alfred at your Ollama server. Other AI apps can also control your home through Alfred's MCP server.",
  },
  {
    q: "Does it replace Home Assistant?",
    a: "It can. Alfred uses the same ideas (entities, services, automations, scenes, scripts) and imports your Home Assistant automations, scripts and scenes. It is smaller, faster to set up, and built around the assistant.",
  },
  {
    q: "What hardware do I need?",
    a: "A Raspberry Pi 2 or newer with 1 GB of RAM and an SD card. Any Linux machine or Docker host works too. For Zigbee or Z-Wave devices you also need a USB stick and Zigbee2MQTT or Z-Wave JS.",
  },
  {
    q: "Is it free?",
    a: "Alfred is self-hosted: you run it on your own hardware, and there is no subscription for the hub. If you use a cloud AI provider, that provider bills you for its usage.",
  },
  {
    q: "Can I use it away from home?",
    a: "Yes. Alfred has a built-in tunnel to a relay you host, so there is no port forwarding. Tailscale or your own reverse proxy work as well. Install the web app on your phone for a home-screen icon.",
  },
  {
    q: "Does it work with Siri and Apple Home?",
    a: "Yes. A built-in HomeKit bridge adds your devices to the Home app, so Siri, Control Center and Home automations can use them.",
  },
  {
    q: "What happens if the Pi loses power?",
    a: "Alfred starts again with the Pi and picks up where it left off. Its database writes in batches to protect the SD card, and you can download a full backup from Settings at any time.",
  },
];

/** FAQ: @rivetjs/ui Accordion (resumes on first interaction; answers are in the HTML). */
export function Faq() {
  return (
    <section id="faq" class="section">
      <div class="wrap grid gap-10 lg:grid-cols-[0.8fr_1.6fr] lg:gap-20">
        <h2 class="t-h2 ink">Questions.</h2>
        <Accordion class="faq w-full">
          {faqs.map((item) => (
            <Accordion.Item>
              <Accordion.Heading>
                <Accordion.Trigger>
                  {item.q}
                  <Accordion.Indicator>
                    <Icon icon={ChevronDown} />
                  </Accordion.Indicator>
                </Accordion.Trigger>
              </Accordion.Heading>
              <Accordion.Panel>
                <Accordion.Body>{item.a}</Accordion.Body>
              </Accordion.Panel>
            </Accordion.Item>
          ))}
        </Accordion>
      </div>
    </section>
  );
}
