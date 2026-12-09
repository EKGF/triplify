--
-- PostgreSQL database dump
--

\restrict x8VG4HyCTqCX7sJWJoaB0yOfoC4t0IZACgulAXAVslBC9dmqMb3YS22P6XwS0fP

-- Dumped from database version 17.12
-- Dumped by pg_dump version 17.12

SET statement_timeout = 0;
SET lock_timeout = 0;
SET idle_in_transaction_session_timeout = 0;
SET transaction_timeout = 0;
SET client_encoding = 'UTF8';
SET standard_conforming_strings = on;
SELECT pg_catalog.set_config('search_path', '', false);
SET check_function_bodies = false;
SET xmloption = content;
SET client_min_messages = warning;
SET row_security = off;

SET default_tablespace = '';

SET default_table_access_method = heap;

--
-- Name: My Schema Table; Type: TABLE; Schema: public; Owner: postgres
--

CREATE TABLE public."My Schema Table" (
    "Mixed Case" integer,
    plain text
);


ALTER TABLE public."My Schema Table" OWNER TO postgres;

--
-- Name: items; Type: TABLE; Schema: public; Owner: postgres
--

CREATE TABLE public.items (
    id bigint NOT NULL,
    name text NOT NULL,
    price numeric(10,2),
    ratio double precision,
    active boolean,
    born date,
    seen timestamp(3) without time zone,
    at timestamp with time zone,
    clock time without time zone,
    blob bytea,
    tags text[],
    flag character varying(1)
);


ALTER TABLE public.items OWNER TO postgres;

--
-- Data for Name: My Schema Table; Type: TABLE DATA; Schema: public; Owner: postgres
--

COPY public."My Schema Table" ("Mixed Case", plain) FROM stdin;
7	x
\.


--
-- Data for Name: items; Type: TABLE DATA; Schema: public; Owner: postgres
--

COPY public.items (id, name, price, ratio, active, born, seen, at, clock, blob, tags, flag) FROM stdin;
1	tab\there, line\nbreak, back\\slash	10.50	1500	t	2026-12-07	2026-12-07 09:30:00.125	2026-12-07 08:30:00+00	09:30:00	\\x0aff	{a,b}	Y
2	second	\N	-0.25	f	infinity	infinity	2026-12-08 04:30:00+00	23:59:59	\N	\N	N
\.


--
-- Name: items items_pkey; Type: CONSTRAINT; Schema: public; Owner: postgres
--

ALTER TABLE ONLY public.items
    ADD CONSTRAINT items_pkey PRIMARY KEY (id);


--
-- PostgreSQL database dump complete
--

\unrestrict x8VG4HyCTqCX7sJWJoaB0yOfoC4t0IZACgulAXAVslBC9dmqMb3YS22P6XwS0fP

