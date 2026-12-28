import "@fontsource-variable/wanted-sans";
import { mount } from "svelte";
import "./styles/tokens.css";
import "./styles/base.css";
import { connect } from "$lib/api/connect";
import { App as State } from "$lib/app.svelte";
import App from "./App.svelte";
import portrait from "../../../assets/brand/icon-small.svg?url";

if (import.meta.env.MODE !== "app") {
  const icon = document.createElement("link");
  icon.rel = "icon";
  icon.href = portrait;
  document.head.append(icon);
}

const { backend, ready } = await connect();
const app = await State.start(backend);
mount(App, { target: document.getElementById("app")!, props: { app } });
ready?.(app);
