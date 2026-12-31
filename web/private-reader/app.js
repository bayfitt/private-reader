const PIN_CONFIG_URL = "/reader-data/private-reader-config.json";
const PIN_URL = "/reader-data/library-pins.json";
const LIBRARY_ASSET_ROOT = "/reader-data/library/";
const MAX_PIN_BYTES = 8_000_000;
const MAX_METADATA_BYTES = 12_000_000;
const MAX_RESPONSE_BYTES = 12_000_000;
const MAX_WORD_PAIR_BYTES = 4_000_000;
const WORD_PAIR_RELEASE = "native-paired-layout-proof-v1-20261202";
// Pinned vocalized companion used only when its consonant-word sequence can
// be proven identical to the selected Wikisource text. No source text is
// bundled here; the backend response must match this section digest.
const SHABBAT_VOCALIZED_COMPANION_EDITION = "William Davidson Edition - Vocalized Aramaic";
const SHABBAT_VOCALIZED_COMPANION_PINS = Object.freeze({
  "Shabbat 2a": "82a81cd4d0048d97df577199d48291e53e84c68ebbe38bb50ceda6871cdda962"
});
const SHABBAT_COMPANION_ATTRIBUTION = "Transliteration derived from the William Davidson Edition - Vocalized Aramaic (Koren Noé Talmud; vocalization by Dicta; digitized by Sefaria), licensed CC BY-NC.";
const SHABBAT_COMPANION_SOURCE_URL = "https://www.sefaria.org/Shabbat.2a?lang=bi&vhe=hebrew%7CWilliam_Davidson_Edition_-_Vocalized_Aramaic&with=About";
const WEB_SESSION_URL = "/api/private-reader/web/session";
const LAST_LOCATION_KEY = "private-reader.last-location.v1";
const API_ORIGIN_KEY = "private-reader.api-origin.v1";
const READER_SIZE_KEY = "private-reader.text-size.v1";
const READER_SETTINGS_KEY = "private-reader.display-settings.v1";
const APPEARANCE_PRESETS_KEY = "private-reader.appearance-color-presets.v1";
const PRINT_SETTINGS_KEY = "private-reader.print-settings.v1";
const PRINT_PRESETS_KEY = "private-reader.print-presets.v1";
// CIE 1931 2° matching-function samples from CIE Dataset DOI 10.25039/CIE.DS.xvudnb9b; see THIRD_PARTY_NOTICES.md.
const CIE_MATCHING_FUNCTIONS = [
  "xDUIOcZugzav4h46gu4YOZNskzYIfTI6S8IrOfpopTYNlEg6HvFAObCguTZ1cmE6+rpYOWtQ0DbyYn06319zOeW06TYdWI46UrKIOYUVAzcS/J863KeZOWwX",
  "Ezck7bM6trGsOc8VJTfrUco6BPHBOVBGOTf7UOM674bZOaXeTzftEP86U1rzOa35aDcJuQ47kAwIOgGBgjcYoh87kIcYOnlSkjeRCjM7DsQrOshHpDdYuUk7",
  "72dCOpe3uDdgdWQ7+oRdOr5e0DefQoI7TNh8OiY66zeqy5Q7ZISPOjJABDggB6k7rF6hOgu0EzhQJr47d06zOu6TIziIWtM7b+DEOn+gMzhTGug7YkPXOivG",
  "RDjdzf075z3sOulhWDhqSAs8P8sCO7HQbzh2Pxo824kSO703hjje2Sw8tCgmO4G3lzg0DEQ805E9O1xprDjfvF88uVJYO9AZxDgFZX882vh1O2OV3jjSPpE8",
  "3QiLO4Ko+zjrP6Q80Q2cO36KDTm+abg8r6euO9PZHjlFds48EunDO915Mjnfquc8l+TcOzciSTl4pgI92qz6O36KYznwUBQ962EPPEJzgTmXuik9LFAkPGVz",
  "kzlDk0I9FSI7PAj/pjnPrF09ithSPIZPuzkS2Xk9fnRqPDiezzny9Io9lKaAPDRk4zlJjJg9yniMPDUA+DnkoKY9E9uZPBLCBzovlrY9u/epPPIAFjqXz8k9",
  "9Pi9PKzFJzqKsOE90bDWPGbwPTpCNf89Y/rzPF5mWDpAGhE+uMYKPS64djq/LCU+4JAdPTc7jDqspzs+izcyPd2YnjqqYFQ+nK9IPTGIsjr7TG8+YV9hPYSj",
  "yDoAdYY+2sx8Pfl94Tqy7JY+Bb+NPaqq/TpsXqk+evyePVXeDjsJG74+GBeyPbbgIDtcGdU+lwTHPTokNTtTUe4+HwTePQFUTDu4CgU/y1T3PS0bZzsZXBQ/",
  "6ZoJPm8SgzsLRiU/W/EYPqD4lDuO7jc/fl0pPoMPqTtn9Us/x1k6PosDvzuCumA/r2BLPiyB1jvLnXU/q+xbPtc07zuY/4Q/F7ZrPkV9BDxbxI4/vsF6PuH1",
  "ETysIJg/dX6EPp8IIDwvCqE/aCqLPt25LjyGdqk/V1uRPu0NPjxXW7E/4AKXPrL/TTxFqLg/ZRucPg+KXjy5Vb8/u6igPlOxbzx+ZsU/ta6kPu+8gDxf3co/",
  "JzGoPgr0iTwnvc8/GDCrPiyEkzwTBdQ/8qytPq9nnTzHt9c/mK2vPvuOpzwr3do/5jexPnPqsTwpfd0/wlGyPn9qvDypn98/wv6yPn0FxzwkSeE/hUazPpHM",
  "0TwEg+I/5zSzPjjY3DycXOM/v9WyPuFA6Dw+5eM/7DSyPiEf9Dw9LOQ/11exPsk/AD1NOOQ/KUOwPgqxBj29DuQ/kAGvPgVmDT3EvOM/vp2tPmlhFD2dT+M/",
  "aCKsPuOlGz2A1OI/5JiqPkM2Iz1PVuI/JvuoPuwUKz0IzOE/yzynPvpDMz0SJeE/a1GlPobFOz3RUOA/pSyjPqabRD2rPt8/5segPlHMTT1H5d0/CyaePtRW",
  "Vz0URdw/4UibPkwzYT0kXNo/MDKYPtZZaz2KKNg/veOUPo/CdT1YqNU/h2SRPnY1gD044tI/ba6NPjiwhT39y88/mK+JPqVZiz11Ssw/IFaFPtU5kT10Qsg/",
  "LpCAPuJYlz3ImMM/uqB2PpG6nT3mOL4/HV5rPrZipD0+Qrg/I6ZfPoBZqz2W57E/ZcZTPhynsj21W6s/dAxIPrlTuj1j0aQ/faI8PiJkwj3bY54/tnwxPozY",
  "yj2gCpg/tpcmPkqy0z3swpE/J/AbPpry3D34iYs/qoIRPtSa5j37XIU/1FkHPp608D28g34/xQX7Pbc8+z1ahXI/1PznPYsQAz6hxWY/I5rVPdqnCD5nS1s/",
  "6N7DPUJbDj5/HVA/G8qyPQ0mFD6fQEU/QWyiPaAUGj7lvDo/w+CSPYw3ID4tnjA/CkOEPXifJj5Z8CY//VxtPftcLT5Ivx0/XW1UPRJ5ND59ExU/sZE9Paj2",
  "Oz4T6Aw/040oPTPdQz7YNAU/nyUVPTs0TD4j4/s+6xwDPTIDVT4TLO4+nbLkPK5UXj7MPeE+esrFPBctaD4EFtU+yXepPKuKcj7tqsk+47CPPLZrfT7E8r4+",
  "RdhwPDhnhD6947Q+P0JHPK1Vij57cqs+VIciPNOIkD4wlqI+B4kCPNwQlz7pSJo+lFHOO/D9nT6xhJI+LpCgO0JgpT6WQ4s+c4p3OwpDrT6tg4Q+RQZBO2GZ",
  "tT5AZnw+vOoeO0dPvj4FaHA+xY4SO7FQxz7x0GQ+UkkdO6CJ0D4sZVk+Fbo/Oyrs2T5M/00+zG57O4x84z62rkI+tJGpOwhC7T7dhjc+78nkO9lD9z40myw+",
  "B18YPJzEAD8u/yE+qA5HPKMIBj+RsRc+NIp+PCNlCz9jsg0+Uo+fPA/RED8OFwQ+fIzEPFxDFj/v6fU9IGPuPP+yGz/4wuQ9BJoOPcscIT8KzNQ9nW0oPYJ6",
  "Jj+a+cU99otEPXq+Kz/cSLg9rtRiPQzbMD8Xt6s9tJOBPY/CNT+IQaA9YLWSPVhqOj+Y7pU9Y8mkPbTWPj8jp4w9lsm3PW0QQz8lPIQ906/LPVAgRz80/Xg9",
  "93XgPSgPSz/9fmo9Uxr2PVPgTj/Pylw94UIGPhyPUj+120895MgRPjQYVj9mmEM99YsdPkh4WT+V5zc91XgpPgisXD/3ryw944I1PhGyXz9j0iE9661BPuWM",
  "Yj/TSRc9Wv9NPhI/ZT82JA09kHxaPiDLZz92bwM9+ypnPp4zaj8Ec/Q8ZQp0PuJ5bD/hA+M81IuAPpydbj8lfdI8/CmHPsSecD9K3cI8RuCNPlp9cj/NIrQ8",
  "T6+UPlg5dD8wTKY8oZebPljTdT+ZVpk84JiiPkNMdz+oO408S7KpPomkeD939IE8H+OwPpzceT9K9G48mSq4PvH0ej+si1s87Ye/Pnvtez9EpEk8xfvGPnDH",
  "fD+FKzk8nYfOPiSFfT8nCCo87SzWPucofj/OIBw8Je3dPg21fj8oXA88f8jlPnAofz8SpgM8c73tPl+Dfz9Z4fE788r1Ps7Ffz8QWN478+/9Pn/vfz9nkMw7",
  "txUDPwAAgD99arw7Zj4HP5z2fz/Sya076XALP23Sfz+AjqA7a6sPP0OSfz+gk5Q7HOwTP8E0fz9JtIk7JzEYP1K4fj8kl387+XgcPxEbfj82c207BsMgP8Vf",
  "fT9J5Vw7AQ8lP5+HfD/y3007olwpP86Tez/GVUA7n6stP4iFej9UOTQ7MvsxP41deT91bCk7eUk2P5sbeD/r0B87f5Q6P1K/dj9NWRc7Uto+P1RIdT8w+A87",
  "/BhDP0a2cz8noAk7m05HPwoJcj/xOwQ7sXlLP3xBcD+/Wv8635hPP69gbj8qs/c6yqpTP7hnbD92S/E6FK5XP6hXaj/67es6d6FbP5IxaD8Wguc6R4JfP3/1",
  "ZT/kxuM6DE1jP+2iYz9YSuA6Uv5mP145YT9bmtw6o5JqP1K4Xj/ZRNg6VwduP98fXD8ZC9M6PFtxP8FxWT+ODM06E410P+6vVj/9Y8Y6mJt3P17cUz8/LL86",
  "iIV6Pwn5UD80gLc6YEh9PwcHTj8aM686buJ/P2wHSz8hdqY61imBPzP8Rz8X8Z06CU6CP1PnRD/DS5Y6zF2DP8HKQT/gLZA6jFmEPzSoPj/6Fow6Bz+FPwmA",
  "Oz8FjIk6QgqGPyhSOD/4vIc6O7eGP34eNT/J2YU68kGHP/fkMT9vEoM6WKeHP+ulLj9U7H06CemHP35iKz/gxXM6DgqIP9AbKD+CfWg6bA2IPwPTJD8/31w6",
  "K/aHPzeJIT8Xt1E6LMaHP3A/Hj8pe0c6FHuHP+L1Gj9YtT06mBGHP3usFz9QzzM6aIaGPyZjFD+/Mik6OdaFP84ZET9SSR06Kf+EP2XQDT+2ng86oQOEP/iH",
  "Cj+43gA6uuaCPyFCBz9mRuQ5jKuBP3oABD8HDMk5MlWAP5zEAD8HQrI5Q8p9P7oe+z7XFqE5drV6P2fA9D4YdZQ5/mt3P0tt7j7BKos51+1zP3ck6D7PBYQ5",
  "+zpwP/fk4T6CqHs5cVZsP2Cw2z55snA5JUFoP76F1T6ZW2c58PdjP1tgzz6UQV45r3dfP347yT4UAlQ5O71aP28Swz69Okc5EchVP9/ivD4HrTY5TaBQPw6y",
  "tj5LMyM5xk9LP5aGsD58kA45UOBFPxJnqj4jD/U4wFtAPx1apD4Xt9E4/sU6P5Bhnj57orQ4iiQ1P9l/mD6Scpw4oIMvP2W8kj6cUIg4eu8pP6gejT6zy244",
  "VHQkPxSuhz4Vt1E4mhsfP1Jwgj5wODk4mOIZP1fEej5UlyU4T8MUP4D7cD4P0hU4wrcPP2N6Zz7v5gg49bkKPz81Xj6CqPs3FckFP1EoVT4T+ec3a+gAP4VW",
  "TD6vadY3UDD4PjC+Qz6DTsY3+LDuPqRdOz7F+7Y3JlPlPjMzMz6sxac3yBbcPqM8Kz4IHZg3gv7SPll6Iz485Yc3xw7KPqnuGz6JPG43C0zBPuKbFD5BkEs3",
  "x7q4Pk2EDT6sxSc3k1ywPgSoBj5qvgE3WzOoPoAGAD6mMbU2DUSgPoJC8z2Vv1Y2mpOYPnzz5j359LI16SaRPtEi2z0AAAAAxwGKPsHSzz0AAAAA8yGDPo3+",
  "xD0AAAAAsgZ5Pq2euj0AAAAAwENsPqCrsD0AAAAA5fJfPucdpz0AAAAAQxFUPm3xnT0AAAAAF6BIPowllT0AAAAAap09Pt+3jD0AAAAAPQczPgKmhD0AAAAA",
  "jNsoPiPbeT0AAAAAcxgfPkoYaz0AAAAAUb0VPvb/XD0AAAAALsoMPkqPTz0AAAAACD8EPmzDQj0AAAAAtTf4PYWZNj0AAAAA7rvoPTELKz0AAAAAUgraPY0X",
  "ID0AAAAAgCrMPffDFT0AAAAAHiS/Pc0VDD0AAAAAxf6yPW8SAz0AAAAAsbunPSZ09TwAAAAAkEudPfsA5jwAAAAAK52TPayw1zwAAAAAS5+KPYloyjwAAAAA",
  "uECCPe0NvjwAAAAAB/h0PYeXsjwAAAAAH4hmPffxpzwAAAAAKfhYPVvznTwAAAAAmQ5MPddxlDwAAAAA5pE/PZZDizwAAAAA51YzPapIgjwAAAAA7GwnPaUX",
  "czwAAAAADvIbPTFGYjwAAAAAbQQRPfhIUjwAAAAAJ8IGPRtMQzwAAAAAwWH6PNtXNTwAAAAAWX7oPLlRKDwAAAAAItHXPJsxHDwAAAAAIlHIPHnvEDwAAAAA",
  "WvW5PDyDBjwAAAAA9risPOnQ+TsAAAAA7Y+gPNgs6DsAAAAAb2aVPE/91zsAAAAArSiLPFglyTsAAAAA48KBPAGIuzsAAAAAcVRyPNQUrzsAAAAAw5xiPMaz",
  "ozsAAAAAsyZUPIU8mTsAAAAAjblGPLuGjzsAAAAAxRs6PBJqhjsAAAAAuiYuPI6OezsAAAAAi9YiPBc3azsAAAAAdy4YPHXSWzsAAAAAwTEOPFtlTTsAAAAA",
  "puMEPHf0PzsAAAAArnX4O1lyMzsAAAAAtkjoO5jDJzsAAAAA7inZO/nXHDsAAAAA2QLLOz+fEjsAAAAA8by9OykJCTsAAAAA6USxO8AHADsAAAAAI5ClO78m",
  "7zoAAAAAXJWaO6lK3zoAAAAAS0uQO9Jt0DoAAAAAoKiGO8eCwjoAAAAAY0J7O/p3tToAAAAAGVdqO8Q/qToAAAAA+oRaO6DSnToAAAAAn8FLOwopkzoAAAAA",
  "owI+O347iToAAAAAbjsxO+kAgDoAAAAAQFklO3rXbjoAAAAAY0gaO3nbXjoAAAAAGvUPO1TxTzoAAAAAtEsGO4/8QToAAAAALXn6OqvmNDoAAAAAJH/pOs6j",
  "KDoAAAAADJjZOn8nHToAAAAAjrLKOkNlEjoAAAAAab28OpxQCDoAAAAAWaSvOsm1/TkAAAAADVqjOhD16zkAAAAA1teXOlhV2zkAAAAA/xaNOufMyzkAAAAA",
  "uxCDOgZSvTkAAAAAaHZzOmnWrzkAAAAA6hRiOtNIozkAAAAAcelROiablzkAAAAAduBCOka/jDkAAAAAZOY0Og+ngjkAAAAARugnOqKJcjkAAAAAXNgbOjod",
  "YTkAAAAAAqsQOhP4UDkAAAAAh1QGOk8JQjkAAAAAf5L5OQ5ANDkAAAAAHvnnORuKJzkAAAAAKsDXObHSGzkAAAAA5crIOQ4FETkAAAAAovy6OXkMBzkAAAAA",
  "sziuOYKo+zgAAAAAGGeiOR2W6jgAAAAAxXWXOanH2jgAAAAA91CNOacgzDgAAAAA6uSDOYGEvjgAAAAApzt2OafWsTgAAAAARNFlOYv7pTgAAAAA+nVWOTbk",
  "mjgAAAAAWxxIOf+GkDgAAAAAEbc6OTzahjgAAAAArzguOYKoezgAAAAA1Y0iORPOajgAAAAApaUXOdAMWzgAAAAAk3YNOfxWTDgAAAAAJPcDOdmePjgAAAAA",
  "oDv2OKfWMTgAAAAABL/lOFjuJTgAAAAAXGHWOE/VGjgAAAAAgQ7IOP18EDgAAAAAWLK6ONPWBjgAAAAAsjiuOIKo+zcAAAAAT46iOMDO6jcAAAAAxaaXOHEO",
  "2zcAAAAAH3iNODhZzDcAAAAAc/iDOLqgvjcAAAAApTt2OKfWsTcAAAAAJLllOB3qpTcAAAAAVFNWODLLmjcAAAAATPhHOPJskDcAAAAAIJY6OHLChjcAAAAA",
  "9RouOI99ezcAAAAAgHUiOOmqajcAAAAANpcXOPv3WjcAAAAAW3INOONQTDcAAAAAJvkDOL2hPjcAAAAApTv2N6fWMTcAAAAA76TlN4XbJTcAAAAAFR3WNwWk",
  "GjcAAAAAtpjHN+onEDcAAAAAZQy6N/deBjcAAAAAtmytN+CB+jYAAAAA3aqhNzqG6TYAAAAAjbaWN3Sz2TYAAAAAKIKMN+71yjYAAAAAIwCDNws6vTYAAAAA",
  "vEV0NyhssDYAAAAAVLtjN+R5pDYAAAAAEE5UN5lVmTYAAAAAuOxFN8ryjjYAAAAA8YU4N/pEhTYAAAAAgggsN1Z/eDYAAAAAXmIgN7WrZzYAAAAA8IQVNwL6",
  "VzYAAAAAIGQLN8NYSTYAAAAA0/MBN3u2OzYAAAAA1k/yNqoBLzYAAAAAhefhNgsoIzYAAAAAEJrSNrUaGDYAAAAAUlbENknNDTYAAAAAGwu3Nl0zBDYAAAAA",
  "RqeqNhiB9jUAAAAA4hifNsbP5TUAAAAAilGUNvo91jUAAAAAQkWKNmK6xzUAAAAAF+iANr8zujUAAAAAUFxwNuOYrTUAAAAAxBVgNqnXoTUAAAAADuhQNkLh",
  "ljUAAAAAD8JCNlGpjDUAAAAAoZI1NnMjgzUAAAAApkgpNqKGdDUAAAAAWNIdNhv4YzUAAAAAZyETNquGVDUAAAAA+CkJNjAhRjUAAAAAYcD/NYy2ODUAAAAA",
  "YnDuNZs1LDUAAAAAHUveNWaMIDUAAAAAMTzPNTysFTUAAAAAyDLBNe+ICzUAAAAA+x20NU4WAjUAAAAA4eynNUuQ8jQAAAAA"
].join("");
let cieObserverView = null;
let cieReferenceRgb = null;
const COMMENTARY_KEY_PREFIX = "private-reader.commentary-sources.v1:";
const MAX_COMMENTARY_LINKS = 192;
const MAX_COMMENTARY_PARAGRAPHS = 2000;
const MAX_COMMENTARY_BYTES = 8_000_000;
const PRINT_PAPER_SIZES_MM = {
  letter: [215.9, 279.4],
  legal: [215.9, 355.6],
  tabloid: [279.4, 431.8],
  a3: [297, 420],
  a4: [210, 297],
  a5: [148, 210],
  b5: [176, 250],
  executive: [184.15, 266.7]
};
const DEFAULT_PRINT_SETTINGS = {
  scope: "section",
  rangeStart: 0,
  rangeEnd: 0,
  sectionStart: 0,
  sectionEnd: 0,
  paper: "letter",
  orientation: "portrait",
  customWidth: 215.9,
  customHeight: 279.4,
  margins: { top: 12, bottom: 12, inside: 10, outside: 10 },
  binding: "left",
  gutterMm: 6,
  textSizePt: 12,
  trackSizesPt: [12, 12, 12],
  columnMask: 7,
  fontFamily: "sans",
  pageSizeOverrides: ""
};

const el = id => document.getElementById(id);
const state = {
  pins: null,
  byTitle: new Map(),
  catalogToc: null,
  catalogPinnedPresence: null,
  catalogTrail: [],
  catalogReady: false,
  apiOrigin: location.origin,
  browserSessionActive: false,
  publicReader: false,
  pendingBrowserExchange: null,
  activeWork: null,
  activeSectionIndex: -1,
  activeRows: [],
  commentary: {
    generation: 0,
    ref: "",
    status: "idle",
    links: [],
    sources: [],
    selected: new Set(),
    notes: [],
    skipped: 0,
    error: "",
    selectionVersion: 0,
    pending: null,
    pendingVersion: -1,
    discoveryPromise: null,
    unavailable: 0
  },
  showHebrew: true,
  showTransliteration: true,
  showEnglish: true,
  readerSize: 1.125,
  settings: {
    theme: "light",
    temperature: 800,
    appearance: {
      enabled: false,
      bedtime: false,
      selected: 0,
      profiles: [
        { background: true, hue: 0, whiteness: 1, position: 1, start: 420 },
        { background: false, hue: 0, whiteness: 1, position: 0.7894736842105263, start: 1260 },
        { background: false, hue: 0, whiteness: 1, position: 0, start: 1380 }
      ]
    },
    layout: "continuous",
    menuSize: 100,
    keepScreenOn: true,
    flickFriction: 1,
    lineSpacing: 1.85,
    columnSpacing: 10,
    hebrewCompression: 100,
    hebrewCompressionEnabled: true,
    hebrewCompressionLimit: 0,
    trackScales: [1, 1, 1],
    englishCompressionEnabled: true,
    englishCompressionLimit: 35,
    transliterationCompressionEnabled: true,
    transliterationCompressionLimit: 0,
    englishHyphenation: true,
    transliterationCantillation: true,
    // Match native's first-run choice while retaining any saved PWA selection.
    hebrewFont: "ezra",
    englishFont: "sans",
    transliterationFont: "trope-sans",
    columnMask: 7
  },
  printSettings: {
    ...DEFAULT_PRINT_SETTINGS,
    margins: { ...DEFAULT_PRINT_SETTINGS.margins }
  },
  printPresets: {},
  printPresetSelection: "",
  installPrompt: null,
  toastTimer: 0,
  appearanceClockTimer: 0
};

const APPEARANCE_NAMES = ["Day", "Night", "Bedtime"];
const DEFAULT_APPEARANCE = {
  enabled: false,
  bedtime: false,
  selected: 0,
  profiles: [
    { background: true, hue: 0, whiteness: 1, position: 1, start: 420 },
    { background: false, hue: 0, whiteness: 1, position: positionAtTemperature(2600), start: 1260 },
    { background: false, hue: 0, whiteness: 1, position: 0, start: 1380 }
  ]
};
let appearanceColorPresets = {};

function clamp(value, minimum, maximum) {
  return Math.max(minimum, Math.min(maximum, value));
}

function defaultAppearance() {
  return {
    ...DEFAULT_APPEARANCE,
    profiles: DEFAULT_APPEARANCE.profiles.map(profile => ({ ...profile }))
  };
}

function normalizeAppearance(value) {
  const appearance = defaultAppearance();
  if (!value || typeof value !== "object" || Array.isArray(value)) return appearance;
  appearance.selected = Number.isInteger(value.selected) ? clamp(value.selected, 0, 2) : 0;
  appearance.bedtime = value.bedtime === true;
  appearance.enabled = value.enabled === true;
  if (Array.isArray(value.profiles) && value.profiles.length === 3) {
    appearance.profiles = appearance.profiles.map((fallback, index) => {
      const profile = value.profiles[index];
      if (!profile || typeof profile !== "object" || Array.isArray(profile)) return fallback;
      return {
        background: typeof profile.background === "boolean" ? profile.background : fallback.background,
        hue: Number.isFinite(profile.hue) ? clamp(profile.hue, 0, 360) : fallback.hue,
        whiteness: Number.isFinite(profile.whiteness) ? clamp(profile.whiteness, 0, 1) : fallback.whiteness,
        position: Number.isFinite(profile.position) ? clamp(profile.position, 0, 1) : fallback.position,
        start: Number.isFinite(profile.start) ? Math.round(clamp(profile.start, 0, 1439)) : fallback.start
      };
    });
  }
  if (appearance.enabled && !validAppearanceTimes(appearance)) appearance.enabled = false;
  return appearance;
}

function readDisplaySettings() {
  let saved = null;
  try {
    saved = JSON.parse(localStorage.getItem(READER_SETTINGS_KEY) || "null");
  } catch { /* Display preferences are optional when browser storage is unavailable. */ }
  if (saved && typeof saved === "object" && !Array.isArray(saved)) {
    if (["light", "dark", "temperature"].includes(saved.theme)) state.settings.theme = saved.theme;
    if (Number.isFinite(saved.temperature)) state.settings.temperature = Math.round(clamp(saved.temperature, 800, 6500));
    if (saved.appearance && typeof saved.appearance === "object") {
      state.settings.appearance = normalizeAppearance(saved.appearance);
    } else {
      const day = state.settings.appearance.profiles[0];
      day.background = saved.theme !== "dark";
      if (saved.theme === "temperature") day.position = temperatureProgress(state.settings.temperature) / 10000;
    }
    // The current PWA reader is continuous-only; old saved verse layout values migrate here.
    state.settings.layout = "continuous";
    if (Number.isFinite(saved.menuSize)) {
      const menuSize = clamp(saved.menuSize, 85, 125);
      state.settings.menuSize = 85 + 5 * Math.round((menuSize - 85) / 5);
    }
    if (typeof saved.keepScreenOn === "boolean") state.settings.keepScreenOn = saved.keepScreenOn;
    if (Number.isFinite(saved.flickFriction)) state.settings.flickFriction = Math.round(clamp(saved.flickFriction, .5, 2) * 100) / 100;
    if (Number.isFinite(saved.lineSpacing)) state.settings.lineSpacing = clamp(saved.lineSpacing, 1.25, 2.65);
    if (Number.isFinite(saved.columnSpacing)) state.settings.columnSpacing = Math.round(clamp(saved.columnSpacing, 0, 32));
    if (Number.isFinite(saved.hebrewCompression)) state.settings.hebrewCompression = Math.round(clamp(saved.hebrewCompression, 70, 100));
    if (typeof saved.hebrewCompressionEnabled === "boolean") state.settings.hebrewCompressionEnabled = saved.hebrewCompressionEnabled;
    if (Number.isFinite(saved.hebrewCompressionLimit)) state.settings.hebrewCompressionLimit = Math.round(clamp(saved.hebrewCompressionLimit, 0, 65));
    if (Array.isArray(saved.trackScales) && saved.trackScales.length === 3 &&
        saved.trackScales.every(value => Number.isFinite(value) && value > 0)) {
      state.settings.trackScales = saved.trackScales.map(value => clamp(value, .125, 8));
    }
    if (typeof saved.englishCompressionEnabled === "boolean") state.settings.englishCompressionEnabled = saved.englishCompressionEnabled;
    if (Number.isFinite(saved.englishCompressionLimit)) state.settings.englishCompressionLimit = Math.round(clamp(saved.englishCompressionLimit, 0, 65));
    if (typeof saved.transliterationCompressionEnabled === "boolean") state.settings.transliterationCompressionEnabled = saved.transliterationCompressionEnabled;
    if (Number.isFinite(saved.transliterationCompressionLimit)) state.settings.transliterationCompressionLimit = Math.round(clamp(saved.transliterationCompressionLimit, 0, 65));
    if (typeof saved.englishHyphenation === "boolean") state.settings.englishHyphenation = saved.englishHyphenation;
    if (typeof saved.transliterationCantillation === "boolean") state.settings.transliterationCantillation = saved.transliterationCantillation;
    if (["sans", "serif", "ezra", "ezra-regular"].includes(saved.hebrewFont)) state.settings.hebrewFont = saved.hebrewFont;
    if (["sans", "serif"].includes(saved.englishFont)) state.settings.englishFont = saved.englishFont;
    if (["trope-sans", "trope-serif", "regular"].includes(saved.transliterationFont)) state.settings.transliterationFont = saved.transliterationFont;
    if (Number.isInteger(saved.columnMask) && saved.columnMask >= 1 && saved.columnMask <= 7) state.settings.columnMask = saved.columnMask;
  }
  try {
    const presets = JSON.parse(localStorage.getItem(APPEARANCE_PRESETS_KEY) || "{}");
    if (presets && typeof presets === "object" && !Array.isArray(presets)) {
      appearanceColorPresets = Object.fromEntries(Object.entries(presets).flatMap(([name, color]) => {
        const clean = name.trim();
        if (!clean || !color || typeof color !== "object" || Array.isArray(color)) return [];
        return [[clean, normalizeAppearanceColor(color)]];
      }));
    }
  } catch { appearanceColorPresets = {}; }
}

function temperatureColor(kelvin) {
  const bounded = clamp(kelvin, 800, 6500);
  if (bounded === 800) return [255, 0, 0];
  if (bounded === 6500) return [255, 255, 255];
  const hundreds = bounded / 100;
  let green = 99.4708025861 * Math.log(hundreds) - 161.1195681661;
  const blue = hundreds <= 19 ? 0 : 138.5177312231 * Math.log(hundreds - 10) - 305.0447927307;
  if (bounded < 1200) green *= (bounded - 800) / 400;
  const whiteGreen = 99.4708025861 * Math.log(65) - 161.1195681661;
  const whiteBlue = 138.5177312231 * Math.log(55) - 305.0447927307;
  const channel = value => Math.round(clamp(value, 0, 1) * 255);
  return [255, channel(green / whiteGreen), channel(blue / whiteBlue)];
}

function colorHex(rgb) {
  return `#${rgb.map(value => Math.round(value).toString(16).padStart(2, "0")).join("")}`;
}

function colorHex01(rgb) {
  return colorHex(rgb.map(value => clamp(value, 0, 1) * 255));
}

function temperatureAtPosition(position) {
  const bounded = clamp(position, 0, 1);
  return Math.round(1 / ((1 - bounded) / 800 + bounded / 6500));
}

const MENU_TEMPERATURE_MARKS = [800, 2300, 4000, 6500];

function positionAtTemperature(kelvin) {
  const bounded = clamp(Number(kelvin), 800, 6500);
  return clamp((1 / bounded - 1 / 800) / (1 / 6500 - 1 / 800), 0, 1);
}

function menuKelvinAt(fraction) {
  const scaled = clamp(fraction, 0, 1) * 3;
  const band = Math.min(2, Math.floor(scaled));
  return Math.round(MENU_TEMPERATURE_MARKS[band] +
    (scaled - band) * (MENU_TEMPERATURE_MARKS[band + 1] - MENU_TEMPERATURE_MARKS[band]));
}

function menuTemperatureFraction(kelvin) {
  const bounded = clamp(kelvin, 800, 6500);
  const band = bounded <= MENU_TEMPERATURE_MARKS[1] ? 0 : bounded <= MENU_TEMPERATURE_MARKS[2] ? 1 : 2;
  return (band + (bounded - MENU_TEMPERATURE_MARKS[band]) /
    (MENU_TEMPERATURE_MARKS[band + 1] - MENU_TEMPERATURE_MARKS[band])) / 3;
}

function profileTemperatureStep(profile, direction) {
  const fraction = menuTemperatureFraction(temperatureAtPosition(profile.position));
  profile.position = positionAtTemperature(menuKelvinAt(fraction + direction * 0.001));
}

function temperatureTint(kelvin) {
  const bounded = Math.round(clamp(kelvin, 800, 6500));
  if (bounded <= 800) return [1, 0, 0];
  if (bounded >= 6500) return [1, 1, 1];
  if (!cieObserverView) {
    const bytes = Uint8Array.from(atob(CIE_MATCHING_FUNCTIONS), character => character.charCodeAt(0));
    cieObserverView = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  }
  if (!cieReferenceRgb) cieReferenceRgb = blackbodyRgb(6500, cieObserverView);
  const rgb = blackbodyRgb(bounded, cieObserverView);
  return rgb.map((channel, index) => Math.max(channel / cieReferenceRgb[index], 0));
}

function blackbodyRgb(kelvin, view) {
  const xyz = [0, 0, 0];
  const hcOverK = (6.62607015e-34 * 299792458) / 1.380649e-23;
  for (let index = 0; index < 471; index += 1) {
    const wavelengthNm = 360 + index;
    const wavelengthM = wavelengthNm * 1e-9;
    const edge = wavelengthNm === 360 || wavelengthNm === 830 ? 0.5 : 1;
    const scale = edge * wavelengthM ** -5;
    const exponent = hcOverK / wavelengthM;
    const denominator = Math.expm1(exponent / kelvin);
    for (let channel = 0; channel < 3; channel += 1) {
      const observer = view.getFloat32((index * 3 + channel) * 4, true);
      xyz[channel] += scale * observer / denominator;
    }
  }
  const normalized = xyz.map(channel => channel / xyz[1]);
  const [x, y, z] = normalized;
  return [
    (12831 / 3959) * x - (329 / 214) * y - (1974 / 3959) * z,
    (-851781 / 878810) * x + (1648619 / 878810) * y + (36519 / 878810) * z,
    (705 / 12673) * x - (2585 / 12673) * y + (705 / 667) * z
  ];
}

function saturatedHue(hue) {
  const sector = ((hue % 360) + 360) % 360 / 60;
  const middle = 1 - Math.abs((sector % 2) - 1);
  switch (Math.floor(sector)) {
    case 0: return [1, middle, 0];
    case 1: return [middle, 1, 0];
    case 2: return [0, 1, middle];
    case 3: return [0, middle, 1];
    case 4: return [middle, 0, 1];
    default: return [1, 0, middle];
  }
}

function profileBaseColor(hue, whiteness) {
  const white = clamp(whiteness, 0, 1);
  return saturatedHue(hue).map(channel => channel * (1 - white) + white);
}

function linearChannel(channel) {
  return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
}

function srgbChannel(channel) {
  return channel <= 0.0031308 ? channel * 12.92 : 1.055 * channel ** (1 / 2.4) - 0.055;
}

function applyProfileTemperature(base, kelvin, tint = temperatureTint(kelvin)) {
  if (kelvin <= 800) return [1, 0, 0];
  if (kelvin >= 6500) return base;
  const weight = (kelvin - 800) / 5700;
  const channels = base.map((channel, index) => tint[index] * ((1 - weight) + weight * linearChannel(channel)));
  const peak = Math.max(...channels);
  return channels.map(channel => srgbChannel(channel / peak));
}

function relativeLuminance(rgb) {
  return rgb.map(linearChannel).reduce((sum, channel, index) => sum + channel * [0.2126, 0.7152, 0.0722][index], 0);
}

function contrastRatio(first, second) {
  const a = relativeLuminance(first) + 0.05;
  const b = relativeLuminance(second) + 0.05;
  return Math.max(a, b) / Math.min(a, b);
}

function fitContrast(color, surface, endpoint, minimum) {
  if (contrastRatio(color, surface) >= minimum) return color;
  const mix = amount => color.map((channel, index) => channel + (endpoint[index] - channel) * amount);
  let low = 0;
  let high = 1;
  for (let iteration = 0; iteration < 16; iteration += 1) {
    const middle = (low + high) / 2;
    if (contrastRatio(mix(middle), surface) < minimum) low = middle;
    else high = middle;
  }
  return mix(high);
}

function profilePalette(profile) {
  const kelvin = temperatureAtPosition(profile.position);
  const tint = temperatureTint(kelvin);
  const color = applyProfileTemperature(profileBaseColor(profile.hue, profile.whiteness), kelvin, tint);
  const black = [0, 0, 0];
  const white = [1, 1, 1];
  const paper = profile.background ? fitContrast(color, black, white, 4.65) : black;
  const ink = profile.background ? black : color;
  const accent = profile.background ? black : (color.every(channel => channel === 1) ? [1, 0.86, 0] : color);
  let chapter;
  if (color[0] === 1 && color[1] === 0 && color[2] === 0) {
    chapter = profile.background ? [52 / 255, 0, 0] : [235 / 255, 0, 0];
  } else {
    const hues = profile.background ? [258, 336] : [195, 48];
    const swatches = hues.map(hue => applyProfileTemperature(profileBaseColor(hue, 0.12), kelvin, tint));
    const brightness = profile.background ? 0.44 : 0.92;
    const endpoint = profile.background ? black : white;
    const base = swatches[0].map(channel => channel * brightness);
    const primary = fitContrast(base, paper, endpoint, 4.55);
    const separation = Math.max(...primary.map((channel, index) => Math.abs(channel - accent[index])));
    const alternate = Math.max(0, 1 - separation / 0.12);
    const heading = swatches[0].map((channel, index) =>
      (channel * (1 - alternate) + swatches[1][index] * alternate) * brightness);
    chapter = fitContrast(heading, paper, endpoint, 4.55);
  }
  return { paper, ink, accent, chapter, menuButton: applyProfileTemperature([1, 0.8, 0.14], kelvin, tint), light: profile.background };
}

function normalizeAppearanceColor(value) {
  const fallback = { background: true, hue: 0, whiteness: 1, position: 1 };
  return {
    background: typeof value.background === "boolean" ? value.background : fallback.background,
    hue: Number.isFinite(value.hue) ? clamp(value.hue, 0, 360) : fallback.hue,
    whiteness: Number.isFinite(value.whiteness) ? clamp(value.whiteness, 0, 1) : fallback.whiteness,
    position: Number.isFinite(value.position) ? clamp(value.position, 0, 1) : fallback.position
  };
}

function validAppearanceTimes(appearance = state.settings.appearance) {
  const count = appearance.bedtime ? 3 : 2;
  const starts = appearance.profiles.slice(0, count).map(profile => profile.start);
  return starts.every((start, index) => Number.isInteger(start) && start >= 0 && start < 1440 && starts.slice(0, index).every(previous => previous !== start));
}

function activeAppearanceIndex(minute = null) {
  const appearance = state.settings.appearance;
  if (!appearance.enabled || !validAppearanceTimes(appearance)) return appearance.selected;
  const count = appearance.bedtime ? 3 : 2;
  let active = 0;
  let nearest = 1440;
  if (!Number.isFinite(minute)) {
    const now = new Date();
    minute = now.getHours() * 60 + now.getMinutes();
  }
  const localMinute = clamp(Math.floor(minute), 0, 1439);
  for (let index = 0; index < count; index += 1) {
    const elapsed = (localMinute + 1440 - appearance.profiles[index].start) % 1440;
    if (elapsed < nearest) {
      nearest = elapsed;
      active = index;
    }
  }
  return active;
}

function appearanceTimeValue(minute) {
  return `${String(Math.floor(minute / 60)).padStart(2, "0")}:${String(minute % 60).padStart(2, "0")}`;
}

function parseAppearanceTime(value) {
  const match = /^(\d{2}):(\d{2})$/.exec(value);
  if (!match) return null;
  const hour = Number(match[1]);
  const minute = Number(match[2]);
  return hour <= 23 && minute <= 59 ? hour * 60 + minute : null;
}

function sortedPresetNames() {
  return Object.keys(appearanceColorPresets).sort((a, b) => a.localeCompare(b, undefined, { sensitivity: "base" }));
}

function persistAppearancePresets() {
  try { localStorage.setItem(APPEARANCE_PRESETS_KEY, JSON.stringify(appearanceColorPresets)); }
  catch { showToast("The browser could not save color presets."); }
  syncAppearanceControls();
}

function saveAppearancePreset(name, replaceExisting = false) {
  const cleanName = String(name || "").trim();
  if (!cleanName) {
    showToast("Enter a preset name.");
    return false;
  }
  const existing = Object.keys(appearanceColorPresets).find(saved => saved.toLocaleLowerCase() === cleanName.toLocaleLowerCase());
  if (existing && !replaceExisting && !window.confirm(`Replace color preset “${existing}”?`)) return false;
  const key = existing || cleanName;
  const profile = state.settings.appearance.profiles[state.settings.appearance.selected];
  appearanceColorPresets[key] = normalizeAppearanceColor(profile);
  state.appearancePresetSelection = key;
  persistAppearancePresets();
  if (el("appearancePresetName")) el("appearancePresetName").value = key;
  showToast(`Saved ${key}.`);
  return true;
}

function applyAppearancePreset(name) {
  const color = appearanceColorPresets[name];
  if (!color) return false;
  const appearance = state.settings.appearance;
  const profile = appearance.profiles[appearance.selected];
  profile.background = color.background;
  profile.hue = color.hue;
  profile.whiteness = color.whiteness;
  profile.position = color.position;
  state.appearancePresetSelection = name;
  persistReaderSettings();
  return true;
}

function deleteAppearancePreset(name, confirmed = false) {
  if (!appearanceColorPresets[name]) return false;
  if (!confirmed && !window.confirm(`Delete color preset “${name}”?`)) return false;
  delete appearanceColorPresets[name];
  state.appearancePresetSelection = sortedPresetNames()[0] || "";
  persistAppearancePresets();
  return true;
}

function syncAppearanceControls(active = activeAppearanceIndex()) {
  const appearance = state.settings.appearance;
  const profile = appearance.profiles[appearance.selected];
  const activeName = APPEARANCE_NAMES[active];
  const editing = active === appearance.selected ? "" : ` · Editing ${APPEARANCE_NAMES[appearance.selected]}`;
  if (el("appearanceEnabled")) el("appearanceEnabled").checked = appearance.enabled;
  if (el("appearanceBedtimeRow")) el("appearanceBedtimeRow").hidden = !appearance.enabled;
  if (el("appearanceBedtime")) el("appearanceBedtime").checked = appearance.bedtime;
  if (el("appearanceActive")) el("appearanceActive").textContent = `Active profile · ${activeName}${editing}`;
  if (el("appearanceProfile")) el("appearanceProfile").value = String(appearance.selected);
  if (el("appearanceStart")) el("appearanceStart").value = appearanceTimeValue(profile.start);
  if (el("appearanceBackground")) el("appearanceBackground").checked = profile.background;
  if (el("appearanceText")) el("appearanceText").checked = !profile.background;
  if (el("appearanceHue")) el("appearanceHue").value = String(profile.hue);
  if (el("appearanceHueValue")) el("appearanceHueValue").value = `${Math.round(profile.hue)}°`;
  if (el("appearanceWhiteness")) el("appearanceWhiteness").value = String(Math.round(profile.whiteness * 1000) / 10);
  if (el("appearanceWhitenessValue")) el("appearanceWhitenessValue").value = `${(profile.whiteness * 100).toFixed(1)}%`;
  const kelvin = temperatureAtPosition(profile.position);
  if (el("appearanceTemperature")) el("appearanceTemperature").value = String(Math.round(menuTemperatureFraction(kelvin) * 10000));
  if (el("appearanceTemperatureValue")) el("appearanceTemperatureValue").value = `${kelvin} K`;
  if (el("appearanceTemperatureNumber") && document.activeElement !== el("appearanceTemperatureNumber")) el("appearanceTemperatureNumber").value = String(kelvin);
  const names = sortedPresetNames();
  const presetSelect = el("appearancePresetList");
  if (presetSelect) {
    const selected = state.appearancePresetSelection && appearanceColorPresets[state.appearancePresetSelection]
      ? state.appearancePresetSelection : (names[0] || "");
    state.appearancePresetSelection = selected;
    presetSelect.replaceChildren();
    const empty = document.createElement("option");
    empty.value = "";
    empty.textContent = names.length ? "Choose a saved preset" : "No saved presets";
    presetSelect.append(empty);
    for (const name of names) {
      const option = document.createElement("option");
      option.value = name;
      option.textContent = name;
      presetSelect.append(option);
    }
    presetSelect.value = selected;
  }
  for (const id of ["appearanceApplyPreset", "appearanceReplacePreset", "appearanceDeletePreset"]) {
    if (el(id)) el(id).disabled = names.length === 0 || !state.appearancePresetSelection;
  }
  if (el("appearanceReplacePreset")) el("appearanceReplacePreset").textContent = `Replace ${state.appearancePresetSelection || "selected preset"}`;
}

function scheduleAppearanceClock() {
  clearTimeout(state.appearanceClockTimer);
  if (!state.settings.appearance.enabled) return;
  const now = new Date();
  const delay = (60 - now.getSeconds()) * 1000 - now.getMilliseconds() + 25;
  state.appearanceClockTimer = setTimeout(() => {
    const active = activeAppearanceIndex();
    syncAppearanceControls(active);
    if (active !== state.activeAppearanceIndex) applyReaderSettings();
    else scheduleAppearanceClock();
  }, Math.max(25, delay));
}

// Keep the PWA's color slider and +/- buttons in step with Android's
// reciprocal-temperature slider rather than treating Kelvin as linear.
function temperatureAtProgress(progress) {
  const fraction = clamp(progress, 0, 10000) / 10000;
  const reciprocal = 1 / 800 + fraction * (1 / 6500 - 1 / 800);
  return Math.round(clamp(1 / reciprocal, 800, 6500));
}

function temperatureProgress(kelvin) {
  const reciprocal = 1 / clamp(kelvin, 800, 6500);
  return Math.round(10000 * (reciprocal - 1 / 800) / (1 / 6500 - 1 / 800));
}

function stepTemperature(kelvin, direction) {
  return temperatureAtProgress(temperatureProgress(kelvin) + direction * 300);
}

function blendColor(from, to, amount) {
  return from.map((value, index) => Math.round(value + (to[index] - value) * amount));
}

function applyReaderSettings() {
  if (!["ezra", "ezra-regular"].includes(state.settings.hebrewFont)) state.settings.hebrewFont = "ezra";
  state.showHebrew = Boolean(state.settings.columnMask & 1);
  state.showTransliteration = Boolean(state.settings.columnMask & 2);
  state.showEnglish = Boolean(state.settings.columnMask & 4);
  const activeProfileIndex = activeAppearanceIndex();
  const palette = profilePalette(state.settings.appearance.profiles[activeProfileIndex]);
  const light = palette.light;
  const blend = (from, to, amount) => from.map((value, index) => value + (to[index] - value) * amount);
  const panel = blend(palette.paper, palette.ink, light ? .08 : .16);
  const panelHover = blend(palette.paper, palette.ink, light ? .13 : .24);
  const quiet = blend(palette.paper, palette.ink, .72);
  const track = blend(palette.paper, palette.ink, .36);
  const root = document.documentElement;
  root.style.setProperty("--background", colorHex01(palette.paper));
  root.style.setProperty("--panel", colorHex01(panel));
  root.style.setProperty("--panel-hover", colorHex01(panelHover));
  root.style.setProperty("--ink", colorHex01(palette.ink));
  root.style.setProperty("--accent", colorHex01(palette.accent));
  root.style.setProperty("--quiet", colorHex01(quiet));
  root.style.setProperty("--track", colorHex01(track));
  root.style.setProperty("--marker", colorHex01(palette.chapter));
  root.style.setProperty("--menu-button", colorHex01(palette.menuButton));
  root.style.setProperty("--error", light ? "#a3261c" : "#ff8a80");
  root.style.setProperty("--menu-scale", String(state.settings.menuSize / 100));
  root.style.setProperty("--line-scale", String(state.settings.lineSpacing));
  root.style.setProperty("--column-gap", `${state.settings.columnSpacing}px`);
  root.style.setProperty("--hebrew-scale", String(state.settings.hebrewCompression / 100));
  const hebrewFaces = {
    sans: '"Reader Hebrew Sans", "Noto Sans Hebrew", sans-serif',
    serif: '"Reader Hebrew Serif", "Noto Serif Hebrew", serif',
    ezra: '"Reader Ezra SIL SR", "Noto Serif Hebrew", serif',
    "ezra-regular": '"Reader Ezra SIL", "Noto Serif Hebrew", serif'
  };
  const englishFaces = { sans: '"Reader Sans", Arial, sans-serif', serif: '"Reader Serif", Georgia, serif' };
  const tropeActive = state.settings.transliterationCantillation && state.settings.transliterationFont !== "regular";
  const transliterationSerif = state.settings.transliterationFont === "trope-serif";
  const transliterationFace = tropeActive
    ? (transliterationSerif ? '"Reader Trope Serif", "Reader Serif", Georgia, serif' : '"Reader Trope Sans", "Reader Sans", Arial, sans-serif')
    : (transliterationSerif ? '"Reader Serif", Georgia, serif' : '"Reader Sans", Arial, sans-serif');
  const hebrewFontSelect = el("hebrewFont");
  if (hebrewFontSelect) {
    for (const option of hebrewFontSelect.options) {
      if (!["ezra", "ezra-regular"].includes(option.value)) {
        option.disabled = true;
        option.hidden = true;
      } else {
        option.disabled = false;
        option.hidden = false;
        option.textContent = option.value === "ezra" ? "Ezra SIL SR" : "Ezra SIL";
      }
    }
  }
  root.style.setProperty("--font-hebrew", hebrewFaces[state.settings.hebrewFont]);
  root.style.setProperty("--font-english", englishFaces[state.settings.englishFont]);
  root.style.setProperty("--font-transliteration", transliterationFace);
  root.style.colorScheme = light ? "light" : "dark";
  state.settings.theme = light ? "light" : "dark";
  state.activeAppearanceIndex = activeProfileIndex;
  document.body.dataset.theme = state.settings.theme;
  document.body.dataset.readingLayout = state.settings.layout;
  const themeColor = document.querySelector('meta[name="theme-color"]');
  if (themeColor) themeColor.content = colorHex01(palette.paper);
  if (el("appTheme")) el("appTheme").value = state.settings.theme;
  if (el("readingLayout")) el("readingLayout").value = state.settings.layout;
  if (el("menuSize")) {
    el("menuSize").value = String(state.settings.menuSize);
    el("menuSize").setAttribute("aria-valuetext", `${state.settings.menuSize}%`);
  }
  if (el("menuSizeValue")) el("menuSizeValue").value = `${state.settings.menuSize}%`;
  if (el("keepScreenOn")) el("keepScreenOn").checked = state.settings.keepScreenOn;
  if (el("flickFriction")) el("flickFriction").value = String(state.settings.flickFriction);
  if (el("flickFrictionValue")) el("flickFrictionValue").value = `${state.settings.flickFriction.toFixed(2)}× standard friction`;
  if (el("hebrewFont")) el("hebrewFont").value = state.settings.hebrewFont;
  if (el("englishFont")) el("englishFont").value = state.settings.englishFont;
  if (el("transliterationFont")) el("transliterationFont").value = state.settings.transliterationFont;
  if (el("showHebrew")) el("showHebrew").checked = state.showHebrew;
  if (el("showTransliteration")) el("showTransliteration").checked = state.showTransliteration;
  if (el("showEnglish")) el("showEnglish").checked = state.showEnglish;
  if (el("lineSpacing")) el("lineSpacing").value = String(state.settings.lineSpacing);
  if (el("lineSpacingValue")) el("lineSpacingValue").value = `${state.settings.lineSpacing.toFixed(2)}×`;
  if (el("columnSpacing")) el("columnSpacing").value = String(state.settings.columnSpacing);
  if (el("columnSpacingValue")) el("columnSpacingValue").value = `${state.settings.columnSpacing} px`;
  if (el("hebrewCompression")) {
    el("hebrewCompression").value = String(state.settings.hebrewCompression);
    el("hebrewCompression").setAttribute("aria-valuetext", `${state.settings.hebrewCompression}%`);
  }
  if (el("hebrewCompressionValue")) el("hebrewCompressionValue").value = `${state.settings.hebrewCompression}%`;
  syncTrackSizeControls();
  for (const name of ["hebrew", "english", "transliteration"]) {
    const enabled = state.settings[`${name}CompressionEnabled`];
    const limit = state.settings[`${name}CompressionLimit`];
    const toggle = el(`${name}CompressionEnabled`);
    const slider = el(`${name}CompressionLimit`);
    const output = el(name === "hebrew" ? "hebrewCompressionLimitValue" : `${name}CompressionValue`);
    if (toggle) toggle.checked = enabled;
    if (slider) {
      slider.value = String(limit);
      slider.disabled = !enabled;
      slider.setAttribute("aria-valuetext", `${limit}% maximum compression${enabled ? "" : ", unlimited"}`);
    }
    if (output) output.value = enabled ? `${limit}%` : "Unlimited";
  }
  if (el("englishHyphenation")) el("englishHyphenation").checked = state.settings.englishHyphenation;
  if (el("transliterationCantillation")) el("transliterationCantillation").checked = state.settings.transliterationCantillation;
  if (el("temperatureSetting")) el("temperatureSetting").hidden = true;
  syncAppearanceControls(activeProfileIndex);
  syncPrintControls();
  scheduleAppearanceClock();
  if (!el("readerView").hidden) renderPassage();
}

function persistReaderSettings() {
  state.settings.layout = "continuous";
  try { localStorage.setItem(READER_SETTINGS_KEY, JSON.stringify(state.settings)); }
  catch { showToast("The browser could not save display settings."); }
  applyReaderSettings();
}

function trackTextSizeBasePixels() {
  const rootSize = Number.parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
  return state.readerSize * rootSize;
}

function syncTrackSizeControls() {
  const settings = [
    ["hebrewTextSize", "hebrewTextSizeValue", 0],
    ["transliterationTextSize", "transliterationTextSizeValue", 1],
    ["englishTextSize", "englishTextSizeValue", 2]
  ];
  const base = trackTextSizeBasePixels();
  for (const [inputId, outputId, track] of settings) {
    const input = el(inputId);
    const output = el(outputId);
    const value = Math.round(clamp(base * state.settings.trackScales[track], 8, 64) * 2) / 2;
    if (input) {
      input.value = String(value);
      input.setAttribute("aria-valuetext", `${value.toFixed(1)} pixels`);
    }
    if (output) output.value = `${value.toFixed(1)} px`;
  }
}

function normalizePrintSettings(value) {
  const saved = value && typeof value === "object" && !Array.isArray(value) ? value : {};
  const savedMargins = saved.margins && typeof saved.margins === "object" && !Array.isArray(saved.margins)
    ? saved.margins : {};
  const marginValue = (side, legacySide = side) => Number.isFinite(savedMargins[side])
    ? Math.round(clamp(savedMargins[side], 0, 254) * 10) / 10
    : Number.isFinite(savedMargins[legacySide])
      ? Math.round(clamp(savedMargins[legacySide], 0, 254) * 10) / 10
      : DEFAULT_PRINT_SETTINGS.margins[side];
  const margins = {
    top: marginValue("top"), bottom: marginValue("bottom"),
    inside: marginValue("inside", "left"), outside: marginValue("outside", "right")
  };
  const customWidthSaved = Number.isFinite(saved.customWidth) ? Math.round(clamp(saved.customWidth, 100, 500) * 10) / 10 : DEFAULT_PRINT_SETTINGS.customWidth;
  const customHeightSaved = Number.isFinite(saved.customHeight) ? Math.round(clamp(saved.customHeight, 100, 500) * 10) / 10 : DEFAULT_PRINT_SETTINGS.customHeight;
  const customWidth = Math.min(customWidthSaved, customHeightSaved);
  const customHeight = Math.max(customWidthSaved, customHeightSaved);
  return {
    scope: ["range", "section-range", "work"].includes(saved.scope) ? saved.scope : "section",
    rangeStart: Number.isInteger(saved.rangeStart) ? Math.max(0, saved.rangeStart) : 0,
    rangeEnd: Number.isInteger(saved.rangeEnd) ? Math.max(0, saved.rangeEnd) : 0,
    sectionStart: Number.isInteger(saved.sectionStart) ? Math.max(0, saved.sectionStart) : 0,
    sectionEnd: Number.isInteger(saved.sectionEnd) ? Math.max(0, saved.sectionEnd) : 0,
    paper: ["letter", "legal", "tabloid", "a3", "a4", "a5", "b5", "executive", "custom"].includes(saved.paper)
      ? saved.paper : DEFAULT_PRINT_SETTINGS.paper,
    orientation: saved.orientation === "landscape" ? "landscape" : "portrait",
    customWidth,
    customHeight,
    margins,
    binding: saved.binding === "right" ? "right" : "left",
    gutterMm: Number.isFinite(saved.gutterMm) ? Math.round(clamp(saved.gutterMm, 0, 254) * 10) / 10 : DEFAULT_PRINT_SETTINGS.gutterMm,
    textSizePt: Number.isFinite(saved.textSizePt) ? Math.round(clamp(saved.textSizePt, 8, 48) * 10) / 10 : DEFAULT_PRINT_SETTINGS.textSizePt,
    trackSizesPt: Array.isArray(saved.trackSizesPt) && saved.trackSizesPt.length === 3
      ? saved.trackSizesPt.map((size, track) => Number.isFinite(size)
        ? Math.round(clamp(size, 8, 48) * 10) / 10
        : DEFAULT_PRINT_SETTINGS.trackSizesPt[track])
      : Array(3).fill(Number.isFinite(saved.textSizePt)
        ? Math.round(clamp(saved.textSizePt, 8, 48) * 10) / 10
        : DEFAULT_PRINT_SETTINGS.textSizePt),
    columnMask: Number.isInteger(saved.columnMask) && saved.columnMask >= 1 && saved.columnMask <= 7
      ? saved.columnMask : DEFAULT_PRINT_SETTINGS.columnMask,
    fontFamily: saved.fontFamily === "serif" ? "serif" : "sans",
    pageSizeOverrides: typeof saved.pageSizeOverrides === "string" ? saved.pageSizeOverrides.slice(0, 512) : ""
  };
}

function printPresetSettings(value = state.printSettings) {
  const settings = normalizePrintSettings(value);
  return {
    paper: settings.paper,
    orientation: settings.orientation,
    customWidth: settings.customWidth,
    customHeight: settings.customHeight,
    margins: { ...settings.margins },
    binding: settings.binding,
    gutterMm: settings.gutterMm,
    textSizePt: settings.textSizePt,
    trackSizesPt: [...settings.trackSizesPt],
    columnMask: settings.columnMask,
    fontFamily: settings.fontFamily,
    pageSizeOverrides: settings.pageSizeOverrides
  };
}

function printFontFamilies(fontFamily = state.printSettings.fontFamily) {
  const serif = fontFamily === "serif";
  return {
    hebrew: '"Reader Ezra SIL SR", "Noto Serif Hebrew", serif',
    transliteration: state.settings.transliterationCantillation
      ? (serif ? '"Reader Trope Serif", "Reader Serif", Georgia, serif' : '"Reader Trope Sans", "Reader Sans", Arial, sans-serif')
      : (serif ? '"Reader Serif", Georgia, serif' : '"Reader Sans", Arial, sans-serif'),
    english: serif ? '"Reader Serif", Georgia, serif' : '"Reader Sans", Arial, sans-serif'
  };
}

function readPrintSettings() {
  try {
    state.printSettings = normalizePrintSettings(JSON.parse(localStorage.getItem(PRINT_SETTINGS_KEY) || "null"));
  } catch { state.printSettings = normalizePrintSettings(null); }
  try {
    const saved = JSON.parse(localStorage.getItem(PRINT_PRESETS_KEY) || "{}");
    if (saved && typeof saved === "object" && !Array.isArray(saved)) {
      state.printPresets = Object.fromEntries(Object.entries(saved).flatMap(([name, value]) => {
        const clean = name.trim();
        if (!clean || clean.length > 64 || !value || typeof value !== "object" || Array.isArray(value)) return [];
        return [[clean, printPresetSettings(value)]];
      }));
    }
  } catch { state.printPresets = {}; }
}

function persistPrintSettings() {
  state.printSettings = normalizePrintSettings(state.printSettings);
  try { localStorage.setItem(PRINT_SETTINGS_KEY, JSON.stringify(state.printSettings)); }
  catch { showToast("The browser could not save print settings."); }
  syncPrintControls();
}

function setPrintTextSize(value) {
  const next = Math.round(value * 10) / 10;
  const previous = state.printSettings.textSizePt;
  if (!Number.isFinite(next) || next < 8 || next > 48 || !Number.isFinite(previous) || previous <= 0) return false;
  const ratio = next / previous;
  state.printSettings.trackSizesPt = state.printSettings.trackSizesPt
    .map(size => Math.round(clamp(size * ratio, 8, 48) * 10) / 10);
  state.printSettings.textSizePt = next;
  persistPrintSettings();
  return true;
}

function reduceAllPrintText() {
  const previous = state.printSettings.textSizePt;
  const next = Math.max(8, Math.round((previous - 1) * 10) / 10);
  if (next >= previous) {
    showToast("Print text is already at the smallest size.");
    return;
  }
  setPrintTextSize(next);
}

function sortedPrintPresetNames() {
  return Object.keys(state.printPresets).sort((left, right) => left.localeCompare(right, undefined, { sensitivity: "base" }));
}

function syncPrintControls() {
  const settings = state.printSettings;
  const scope = el("printScope");
  if (!scope) return;
  scope.value = settings.scope;
  const rows = state.activeRows;
  for (const [id, desired] of [["printRangeStart", settings.rangeStart], ["printRangeEnd", settings.rangeEnd]]) {
    const select = el(id);
    if (!select) continue;
    select.replaceChildren();
    rows.forEach((row, index) => {
      const option = document.createElement("option");
      option.value = String(index);
      option.textContent = row.reference || `Row ${index + 1}`;
      select.append(option);
    });
    if (!rows.length) {
      const option = document.createElement("option");
      option.value = "0";
      option.textContent = "Open a section first";
      select.append(option);
    }
    select.value = String(Math.min(Math.max(0, desired), Math.max(0, rows.length - 1)));
    select.disabled = settings.scope !== "range" || !rows.length;
  }
  const sections = state.activeWork?.metadata?.sections || [];
  for (const [id, desired] of [["printSectionStart", settings.sectionStart], ["printSectionEnd", settings.sectionEnd]]) {
    const select = el(id);
    if (!select) continue;
    select.replaceChildren();
    sections.forEach((section, index) => {
      const option = document.createElement("option");
      option.value = String(index);
      option.textContent = String(section?.ref || `Section ${index + 1}`);
      select.append(option);
    });
    if (!sections.length) {
      const option = document.createElement("option");
      option.value = "0";
      option.textContent = "Open a work first";
      select.append(option);
    }
    select.value = String(Math.min(Math.max(0, desired), Math.max(0, sections.length - 1)));
    select.disabled = settings.scope !== "section-range" || !sections.length;
  }
  const rowRange = el("printRangeFields");
  if (rowRange) rowRange.hidden = settings.scope !== "range";
  const sectionRange = el("printSectionRangeFields");
  if (sectionRange) sectionRange.hidden = settings.scope !== "section-range";
  const scopeHint = el("printScopeHint");
  if (scopeHint) scopeHint.textContent = settings.scope === "range"
    ? "Choose first and last verse or paragraph in the open section."
    : settings.scope === "section-range"
      ? "Choose first and last section in this verified work."
      : settings.scope === "work"
        ? "Print every section in this verified work. Text is fetched and checked before printing."
        : "Print the full section currently open in the reader.";
  if (el("printPaper")) el("printPaper").value = settings.paper;
  if (el("printOrientation")) el("printOrientation").value = settings.orientation;
  if (el("printCustomDimensions")) el("printCustomDimensions").hidden = settings.paper !== "custom";
  if (el("printPaperWidth")) el("printPaperWidth").value = String(settings.customWidth);
  if (el("printPaperHeight")) el("printPaperHeight").value = String(settings.customHeight);
  for (const side of ["top", "bottom", "inside", "outside"]) {
    const input = el(`printMargin${side[0].toUpperCase()}${side.slice(1)}`);
    if (input) input.value = String(settings.margins[side]);
  }
  if (el("printBinding")) el("printBinding").value = settings.binding;
  if (el("printGutter")) el("printGutter").value = String(settings.gutterMm);
  if (el("printTextSize")) el("printTextSize").value = String(settings.textSizePt);
  for (const [id, bit] of [["printHebrewColumn", 1], ["printTransliterationColumn", 2], ["printEnglishColumn", 4]]) {
    const input = el(id);
    if (input) input.checked = Boolean(settings.columnMask & bit);
  }
  if (el("printFontFamily")) el("printFontFamily").value = settings.fontFamily;
  for (const [id, track] of [["printHebrewSize", 0], ["printTransliterationSize", 1], ["printEnglishSize", 2]]) {
    if (el(id)) el(id).value = String(settings.trackSizesPt[track]);
  }
  if (el("printPageSizeOverrides")) el("printPageSizeOverrides").value = settings.pageSizeOverrides;
  const presetList = el("printPresetList");
  if (presetList) {
    const names = sortedPrintPresetNames();
    presetList.replaceChildren();
    const empty = document.createElement("option");
    empty.value = "";
    empty.textContent = names.length ? "Choose a saved preset" : "No saved presets";
    presetList.append(empty);
    for (const name of names) {
      const option = document.createElement("option");
      option.value = name;
      option.textContent = name;
      presetList.append(option);
    }
    if (state.printPresetSelection && !state.printPresets[state.printPresetSelection]) state.printPresetSelection = "";
    presetList.value = state.printPresetSelection;
  }
  for (const id of ["printPresetApply", "printPresetDelete"]) {
    if (el(id)) el(id).disabled = !state.printPresetSelection || !state.printPresets[state.printPresetSelection];
  }
}

function savePrintPreset(name) {
  const clean = String(name || "").trim();
  if (!clean || clean.length > 64) {
    showToast("Enter a print preset name up to 64 characters.");
    return;
  }
  const existing = Object.keys(state.printPresets).find(saved => saved.toLocaleLowerCase() === clean.toLocaleLowerCase());
  state.printPresets[existing || clean] = printPresetSettings();
  state.printPresetSelection = existing || clean;
  try { localStorage.setItem(PRINT_PRESETS_KEY, JSON.stringify(state.printPresets)); }
  catch { showToast("The browser could not save print presets."); return; }
  syncPrintControls();
  showToast(`Saved print preset “${state.printPresetSelection}”.`);
}

function applyPrintPreset() {
  const preset = state.printPresets[state.printPresetSelection];
  if (!preset) return;
  state.printSettings = normalizePrintSettings({ ...state.printSettings, ...preset, margins: preset.margins });
  persistPrintSettings();
  showToast(`Applied print preset “${state.printPresetSelection}”.`);
}

function deletePrintPreset() {
  const name = state.printPresetSelection;
  if (!name || !state.printPresets[name]) return;
  delete state.printPresets[name];
  state.printPresetSelection = "";
  try { localStorage.setItem(PRINT_PRESETS_KEY, JSON.stringify(state.printPresets)); }
  catch { showToast("The browser could not save print presets."); return; }
  syncPrintControls();
  showToast(`Deleted print preset “${name}”.`);
}

function printDimensions(settings = state.printSettings) {
  let [shortSide, longSide] = settings.paper === "custom"
    ? [settings.customWidth, settings.customHeight]
    : PRINT_PAPER_SIZES_MM[settings.paper] || PRINT_PAPER_SIZES_MM.letter;
  if (settings.orientation === "landscape") [shortSide, longSide] = [longSide, shortSide];
  const firstPageInside = settings.margins.inside + settings.gutterMm;
  const left = settings.binding === "right" ? settings.margins.outside : firstPageInside;
  const right = settings.binding === "right" ? firstPageInside : settings.margins.outside;
  return { width: shortSide, height: longSide, ...settings.margins, left, right,
    contentWidth: shortSide - settings.margins.inside - settings.margins.outside - settings.gutterMm,
    contentHeight: longSide - settings.margins.top - settings.margins.bottom };
}

function parsePrintPageOverrides(value = state.printSettings.pageSizeOverrides) {
  const overrides = new Map();
  const text = String(value || "").trim();
  if (!text) return { overrides };
  for (const entry of text.split(",")) {
    const match = entry.trim().match(/^([1-9]\d{0,2})\s*:\s*(\d{1,2}(?:\.\d)?)$/u);
    if (!match) return { error: "Use page:size pairs such as 2:22, 4:16." };
    const page = Number(match[1]);
    const size = Number(match[2]);
    if (page > 200 || size < 8 || size > 48) return { error: "Page numbers must be 1–200 and text sizes 8–48 pt." };
    if (overrides.has(page)) return { error: `Page ${page} has more than one text-size override.` };
    overrides.set(page, size);
  }
  return { overrides };
}

function compressionMinimum(enabled, maximum) {
  return enabled ? 1 - clamp(maximum, 0, 65) / 100 : 0;
}

let screenWakeLock = null;
let screenWakeLockRequest = null;
let settingsOpener = null;

function shouldKeepScreenAwake() {
  return state.settings.keepScreenOn && document.visibilityState === "visible";
}

function setScreenWakeStatus(message) {
  const status = el("keepScreenOnStatus");
  if (status) status.textContent = message;
}

async function syncScreenWakeLock() {
  if (!shouldKeepScreenAwake()) {
    const current = screenWakeLock;
    screenWakeLock = null;
    if (current && !current.released) {
      try { await current.release(); } catch { /* The browser may already have released the lock. */ }
    }
    setScreenWakeStatus(state.settings.keepScreenOn
      ? "The screen can sleep while this app is in the background."
      : "The screen can sleep normally.");
    return;
  }
  if (!navigator.wakeLock || typeof navigator.wakeLock.request !== "function") {
    setScreenWakeStatus("This browser does not support keeping the screen awake.");
    return;
  }
  if (screenWakeLock && !screenWakeLock.released) {
    setScreenWakeStatus("The screen stays awake while this app is open.");
    return;
  }
  if (screenWakeLockRequest) return screenWakeLockRequest;
  screenWakeLockRequest = navigator.wakeLock.request("screen").then(lock => {
    if (!shouldKeepScreenAwake()) {
      void lock.release().catch(() => {});
      return;
    }
    screenWakeLock = lock;
    lock.addEventListener("release", () => {
      if (screenWakeLock === lock) screenWakeLock = null;
      if (shouldKeepScreenAwake()) setScreenWakeStatus("The browser released the screen wake lock. Reopen the reader or switch back to it to request it again.");
    }, { once: true });
    setScreenWakeStatus("The screen stays awake while this app is open.");
  }).catch(() => {
    screenWakeLock = null;
    setScreenWakeStatus("The browser could not keep the screen awake.");
  }).finally(() => { screenWakeLockRequest = null; });
  return screenWakeLockRequest;
}

function setTemperature(kelvin) {
  const value = Math.round(clamp(Number(kelvin), 800, 6500));
  if (!Number.isFinite(value)) return;
  state.settings.temperature = value;
  persistReaderSettings();
}

function setReaderView(view) {
  document.body.dataset.readerView = view;
  if (view !== "reader") hideReaderControls();
  const pin = state.activeWork?.pin;
  if (view === "library") {
    const category = state.catalogTrail[state.catalogTrail.length - 1];
    el("appTitleHebrew").textContent = category?.heCategory || "";
    el("appTitle").textContent = category?.category || "Private Reader · Library";
  } else if (pin) {
    el("appTitleHebrew").textContent = pin.heTitle || "";
    el("appTitle").textContent = pin.title;
  }
  el("libraryBack").hidden = view !== "library" || state.catalogTrail.length === 0;
  el("openLibraryButton").hidden = !state.browserSessionActive || view !== "reader";
}

function showLibraryHome() {
  el("workView").hidden = true;
  el("readerView").hidden = true;
  el("welcomeView").hidden = state.browserSessionActive;
  setReaderView("library");
  window.scrollTo({ top: 0, behavior: "instant" });
}

class ReaderError extends Error {
  constructor(message, cause, kind = "") {
    super(message, { cause });
    this.name = "ReaderError";
    this.kind = kind;
  }
}

function bytesToHex(bytes) {
  return [...new Uint8Array(bytes)].map(byte => byte.toString(16).padStart(2, "0")).join("");
}

const SHA256_INITIAL_STATE = new Uint32Array([
  0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
  0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19
]);

const SHA256_ROUND_CONSTANTS = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2
]);

function rotateRight32(value, count) {
  return (value >>> count) | (value << (32 - count));
}

function sha256Fallback(bytes) {
  const input = new Uint8Array(bytes);
  const paddedLength = Math.ceil((input.length + 9) / 64) * 64;
  const padded = new Uint8Array(paddedLength);
  padded.set(input);
  padded[input.length] = 0x80;
  const view = new DataView(padded.buffer);
  view.setBigUint64(paddedLength - 8, BigInt(input.length) * 8n, false);

  const hash = SHA256_INITIAL_STATE.slice();
  const words = new Uint32Array(64);
  for (let block = 0; block < paddedLength; block += 64) {
    for (let index = 0; index < 16; index += 1) {
      words[index] = view.getUint32(block + index * 4, false);
    }
    for (let index = 16; index < 64; index += 1) {
      const prior15 = words[index - 15];
      const prior2 = words[index - 2];
      const sigma0 = rotateRight32(prior15, 7) ^ rotateRight32(prior15, 18) ^ (prior15 >>> 3);
      const sigma1 = rotateRight32(prior2, 17) ^ rotateRight32(prior2, 19) ^ (prior2 >>> 10);
      words[index] = (words[index - 16] + sigma0 + words[index - 7] + sigma1) >>> 0;
    }

    let [a, b, c, d, e, f, g, h] = hash;
    for (let index = 0; index < 64; index += 1) {
      const bigSigma1 = rotateRight32(e, 6) ^ rotateRight32(e, 11) ^ rotateRight32(e, 25);
      const choose = (e & f) ^ (~e & g);
      const temporary1 = (h + bigSigma1 + choose + SHA256_ROUND_CONSTANTS[index] + words[index]) >>> 0;
      const bigSigma0 = rotateRight32(a, 2) ^ rotateRight32(a, 13) ^ rotateRight32(a, 22);
      const majority = (a & b) ^ (a & c) ^ (b & c);
      const temporary2 = (bigSigma0 + majority) >>> 0;
      h = g;
      g = f;
      f = e;
      e = (d + temporary1) >>> 0;
      d = c;
      c = b;
      b = a;
      a = (temporary1 + temporary2) >>> 0;
    }
    hash[0] = (hash[0] + a) >>> 0;
    hash[1] = (hash[1] + b) >>> 0;
    hash[2] = (hash[2] + c) >>> 0;
    hash[3] = (hash[3] + d) >>> 0;
    hash[4] = (hash[4] + e) >>> 0;
    hash[5] = (hash[5] + f) >>> 0;
    hash[6] = (hash[6] + g) >>> 0;
    hash[7] = (hash[7] + h) >>> 0;
  }
  return Array.from(hash, word => word.toString(16).padStart(8, "0")).join("");
}

async function sha256(bytes, subtle = globalThis.crypto?.subtle) {
  if (typeof subtle?.digest === "function") return bytesToHex(await subtle.digest("SHA-256", bytes));
  return sha256Fallback(bytes);
}

function u64be(value) {
  let number = BigInt(value);
  const bytes = new Uint8Array(8);
  for (let index = 7; index >= 0; index -= 1) {
    bytes[index] = Number(number & 255n);
    number >>= 8n;
  }
  if (number !== 0n) throw new ReaderError("Source text structure is too large to verify.");
  return bytes;
}

function concatBytes(parts) {
  const length = parts.reduce((total, part) => total + part.length, 0);
  const result = new Uint8Array(length);
  let offset = 0;
  for (const part of parts) {
    result.set(part, offset);
    offset += part.length;
  }
  return result;
}

async function treeDigest(value, budget = { leaves: 0 }) {
  const encoder = new TextEncoder();
  budget.leaves += 1;
  if (budget.leaves > 40_000) throw new ReaderError("This source section has too many values to verify in the browser.");
  if (typeof value === "string") {
    if (budget.leaves > 20_000 || encoder.encode(value).length > 1_000_000) {
      throw new ReaderError("This source section exceeds the browser reader limits.");
    }
    const body = encoder.encode(value);
    return sha256(concatBytes([encoder.encode("S"), u64be(body.length), body]));
  }
  if (Array.isArray(value)) {
    const children = await Promise.all(value.map(child => treeDigest(child, budget)));
    return sha256(concatBytes([encoder.encode("A"), u64be(value.length), ...children.map(hex => Uint8Array.from(hex.match(/../g), byte => parseInt(byte, 16)))]));
  }
  if (value === null) return sha256(encoder.encode("N"));
  if (typeof value === "number" || typeof value === "boolean") {
    return sha256(concatBytes([encoder.encode("J"), encoder.encode(JSON.stringify(value))]));
  }
  throw new ReaderError("The server returned a source tree format this reader does not support.");
}

async function readBounded(response, maxBytes) {
  const announced = Number(response.headers.get("content-length"));
  if (Number.isFinite(announced) && announced > maxBytes) throw new ReaderError("The server response is larger than the reader limit.");
  if (!response.body) {
    const bytes = new Uint8Array(await response.arrayBuffer());
    if (bytes.length > maxBytes) throw new ReaderError("The server response is larger than the reader limit.");
    return bytes;
  }
  const reader = response.body.getReader();
  const parts = [];
  let total = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      total += value.byteLength;
      if (total > maxBytes) {
        await reader.cancel();
        throw new ReaderError("The server response is larger than the reader limit.");
      }
      parts.push(value);
    }
  } finally {
    reader.releaseLock();
  }
  if (Number.isFinite(announced) && announced >= 0 && total !== announced) throw new ReaderError("The server response was truncated.");
  return concatBytes(parts);
}

async function requestBytes(url, { accept, limit, timeout = 20_000 } = {}) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeout);
  try {
    const response = await fetch(url, {
      method: "GET",
      mode: "cors",
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
      referrerPolicy: "no-referrer",
      headers: { Accept: accept },
      signal: controller.signal
    });
    if (!response.ok) {
      const path = new URL(url, location.href).pathname;
      if (response.status === 404 && path === PIN_CONFIG_URL) {
        throw new ReaderError("Your library is not ready on this Reader service yet. Try again shortly or contact the person who invited you.");
      }
      if (response.status === 404 && path === PIN_URL) {
        throw new ReaderError("The Reader service could not load your library setup. Try again shortly or contact the person who invited you.");
      }
      if (response.status === 404 && path.startsWith(LIBRARY_ASSET_ROOT)) {
        throw new ReaderError("This library item is not available right now. Try again shortly.");
      }
      if (response.status === 404 && path === "/library-data.js") {
        throw new ReaderError("The Reader service is still preparing its catalog. Try again shortly.");
      }
      if (response.status === 404 && path.startsWith("/api/v3/texts/")) {
        throw new ReaderError("This passage is not available right now. Try another section or contact support.");
      }
      if (response.status === 401) throw new ReaderError("Your Reader access has ended. Ask your inviter for a new browser invitation.", undefined, "session-expired");
      if (response.status === 403) throw new ReaderError("Access to this browser has been turned off. Contact your inviter.", undefined, "session-revoked");
      throw new ReaderError("The Reader service could not complete that request. Try again. If it keeps happening, contact your inviter.");
    }
    const contentType = (response.headers.get("content-type") || "").split(";", 1)[0].trim().toLowerCase();
    if (contentType !== accept) throw new ReaderError(`The reader server returned ${contentType || "no content type"}; expected ${accept}.`);
    return await readBounded(response, limit);
  } catch (error) {
    if (error instanceof ReaderError) throw error;
    if (error?.name === "AbortError") throw new ReaderError("The reader server did not respond in time.", error);
    if (error instanceof TypeError) throw new ReaderError("The Reader service could not be reached. Check your internet connection and try again.", error);
    throw new ReaderError(error?.message || "The reader request failed.", error);
  } finally {
    clearTimeout(timer);
  }
}

function decode(bytes) {
  try { return new TextDecoder("utf-8", { fatal: true }).decode(bytes); }
  catch { throw new ReaderError("The reader server returned invalid UTF-8."); }
}

function validateOrigin(value) {
  let url;
  try { url = new URL(value.trim()); }
  catch { throw new ReaderError("Enter a complete Reader service address."); }
  const local = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
  const tailnetHttp = url.protocol === "http:" && isTailnetIpv4Host(url.hostname);
  const tailnetDnsHttp = url.protocol === "http:" && isTailscaleDnsHost(url.hostname);
  if (url.protocol !== "https:" && !(local && url.protocol === "http:") && !tailnetHttp && !tailnetDnsHttp) {
    throw new ReaderError("Use HTTPS, a loopback HTTP address, or an HTTP Tailscale IPv4 or *.ts.net address.");
  }
  if (url.username || url.password || url.pathname !== "/" || url.search || url.hash) throw new ReaderError("Enter only the Reader service address, without a page path or extra details.");
  return url.origin;
}

function isTailnetIpv4Host(hostname) {
  const match = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(hostname);
  if (!match) return false;
  const octets = match.slice(1).map(Number);
  return octets.every(octet => octet >= 0 && octet <= 255) &&
    octets[0] === 100 && octets[1] >= 64 && octets[1] <= 127;
}

function isTailscaleDnsHost(hostname) {
  if (hostname.length > 253) return false;
  const labels = hostname.split(".");
  if (labels.length < 4 || labels[labels.length - 2] !== "ts" || labels[labels.length - 1] !== "net") return false;
  return labels.every(label => label.length >= 1 && label.length <= 63 &&
    /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/.test(label));
}

function apiUrl(path) {
  return new URL(path, `${state.apiOrigin}/`);
}

async function loadPins() {
  const configBytes = await requestBytes(new URL(PIN_CONFIG_URL, location.origin), { accept: "application/json", limit: 1_024 });
  let config;
  try { config = JSON.parse(decode(configBytes)); }
  catch (error) { if (error instanceof ReaderError) throw error; throw new ReaderError("The private reader configuration is invalid.", error); }
  if (!config || typeof config !== "object" || Array.isArray(config) || config.schema !== 1 || !/^[a-f0-9]{64}$/.test(config.library_pins_sha256 || "")) {
    throw new ReaderError("The private reader configuration has an unsupported format.");
  }
  const bytes = await requestBytes(new URL(PIN_URL, location.origin), { accept: "application/json", limit: MAX_PIN_BYTES });
  if (await sha256(bytes) !== config.library_pins_sha256) throw new ReaderError("The private library pin file does not match this server's reader configuration.");
  let pins;
  try { pins = JSON.parse(decode(bytes)); }
  catch (error) { if (error instanceof ReaderError) throw error; throw new ReaderError("The private library pin file is invalid.", error); }
  if (pins.schema !== 1 || !Array.isArray(pins.works) || !/^[a-f0-9]{64}$/.test(pins.catalog_sha256 || "")) {
    throw new ReaderError("The private library pin file has an unsupported format.");
  }
  const byTitle = new Map();
  for (const work of pins.works) {
    if (!work || typeof work.title !== "string" || !/^[a-f0-9]{24}$/.test(work.key || "") || !Array.isArray(work.editions)) continue;
    if (byTitle.has(work.title)) throw new ReaderError("The private library contains a duplicate work title.");
    byTitle.set(work.title, work);
  }
  state.pins = pins;
  state.byTitle = byTitle;
}

async function fetchCatalog() {
  const bytes = await requestBytes(apiUrl("/library-data.js"), { accept: "application/javascript", limit: 3_000_000 });
  if (await sha256(bytes) !== state.pins.catalog_sha256) throw new ReaderError("The server catalog digest does not match your private reader pins. No catalog was accepted.");
  const source = decode(bytes).trim();
  const prefix = "var DJANGO_DATA_VARS = ";
  if (!source.startsWith(prefix) || !source.endsWith(";")) throw new ReaderError("The server returned an unsupported library catalog format.");
  let catalog;
  try { catalog = JSON.parse(source.slice(prefix.length, -1)); }
  catch (error) { throw new ReaderError("The verified library catalog could not be parsed.", error); }
  if (!Array.isArray(catalog.toc)) throw new ReaderError("The verified library catalog has no table of contents.");
  state.catalogReady = true;
  state.catalogToc = catalog.toc;
  state.catalogPinnedPresence = null;
  state.catalogTrail = [];
  return catalog;
}

function setConnection(stateName, message) {
  const pill = el("connectionPill");
  pill.dataset.state = stateName;
  const shortLabel = stateName === "connected" ? "Ready" : stateName === "checking" ? "Loading" : stateName === "signed-out" ? "Invite" : "Retry";
  el("connectionLabel").textContent = shortLabel;
  pill.setAttribute("aria-label", `Reader connection: ${shortLabel}`);
  const welcome = el("welcomeStatus");
  welcome.dataset.state = stateName;
  welcome.innerHTML = "";
  const dot = document.createElement("span");
  dot.className = "status-dot";
  dot.setAttribute("aria-hidden", "true");
  const copy = document.createElement("span");
  copy.textContent = message;
  welcome.append(dot, copy);
  el("openLibraryButton").hidden = stateName !== "connected" || document.body.dataset.readerView !== "reader";
  el("retryConnectionButton").hidden = stateName !== "error";
}

function reportError(error, target = "welcomeStatus") {
  const message = isSessionError(error)
    ? error.message
    : "The Reader service could not open your library. Check your connection and try again. If it keeps happening, contact your inviter.";
  setConnection("error", message);
  if (target === "libraryStatus") el("libraryStatus").textContent = message;
  return message;
}

function isSessionError(error) {
  return error instanceof ReaderError && ["session-expired", "session-revoked"].includes(error.kind);
}

function showInvitation(message = "Use an invitation to open your library.") {
  state.browserSessionActive = false;
  state.publicReader = false;
  state.catalogReady = false;
  state.pins = null;
  state.byTitle.clear();
  state.catalogToc = null;
  state.catalogPinnedPresence = null;
  state.catalogTrail = [];
  state.activeWork = null;
  state.activeSectionIndex = -1;
  state.activeRows = [];
  document.body.dataset.auth = "signed-out";
  setReaderView("library");
  el("welcomeView").hidden = false;
  el("workView").hidden = true;
  el("readerView").hidden = true;
  el("librarySearch").disabled = true;
  el("workCount").textContent = "—";
  el("libraryList").replaceChildren();
  el("sectionsList").replaceChildren();
  el("passageContent").replaceChildren();
  el("welcomeCopy").textContent = "Use the one-time invitation you received to add this browser to your library.";
  el("invitePanel").hidden = false;
  el("inviteStatus").textContent = "";
  el("inviteForm").removeAttribute("aria-busy");
  el("redeemInviteButton").disabled = false;
  el("signOutButton").hidden = true;
  el("continueButton").hidden = true;
  setConnection("signed-out", message);
  setTimeout(() => el("invitationCode").focus(), 0);
}

async function browserSessionIsActive() {
  let response;
  try {
    response = await sessionFetch(WEB_SESSION_URL, {
      method: "GET",
      headers: { Accept: "application/json" }
    });
  } catch (error) { throw error; }
  if (response.status === 204) {
    state.publicReader = response.headers.get("X-Private-Reader-Access-Mode") === "public";
    return true;
  }
  state.publicReader = false;
  if (response.status === 401) return false;
  if (response.status === 403) throw new ReaderError("Access to this browser has been turned off. Contact your inviter.", undefined, "session-revoked");
  throw new ReaderError("The Reader service could not check your access. Try again. If it keeps happening, contact your inviter.");
}

function syncSessionControls() {
  el("signOutButton").hidden = !state.browserSessionActive || state.publicReader;
}

async function sessionFetch(path, options) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 20_000);
  try {
    return await fetch(new URL(path, location.origin), {
      ...options,
      mode: "same-origin",
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
      referrerPolicy: "no-referrer",
      signal: controller.signal
    });
  } catch (error) {
    if (error?.name === "AbortError") throw new ReaderError("The Reader service took too long to respond. Try again.", error);
    if (error instanceof TypeError) throw new ReaderError("The Reader service could not be reached. Check your connection and try again.", error);
    throw new ReaderError("The Reader service could not complete that request. Try again.", error);
  } finally {
    clearTimeout(timer);
  }
}

function takeInvitationFromFragment() {
  if (!location.hash) return "";
  const fragment = new URLSearchParams(location.hash.slice(1));
  if (!fragment.has("invite")) return "";
  const invitation = (fragment.get("invite") || "").trim();
  history.replaceState(history.state, "", `${location.pathname}${location.search}`);
  return invitation;
}

function randomHex(byteLength) {
  const bytes = new Uint8Array(byteLength);
  crypto.getRandomValues(bytes);
  return bytesToHex(bytes);
}

async function redeemInvitation(value) {
  const invitation = String(value || "").trim();
  if (!invitation || invitation.length > 256) {
    el("inviteStatus").textContent = "Enter the invitation code you received.";
    el("invitationCode").focus();
    return;
  }
  const form = el("inviteForm");
  const button = el("redeemInviteButton");
  const input = el("invitationCode");
  form.setAttribute("aria-busy", "true");
  button.disabled = true;
  el("inviteStatus").textContent = "Opening your library…";
  try {
    if (!state.pendingBrowserExchange || state.pendingBrowserExchange.invitation !== invitation) {
      state.pendingBrowserExchange = {
        invitation,
        sessionId: randomHex(16),
        sessionSecret: randomHex(32)
      };
    }
    const exchange = state.pendingBrowserExchange;
    const response = await sessionFetch(WEB_SESSION_URL, {
      method: "POST",
      headers: {
        Accept: "application/json",
        "Content-Type": "application/json",
        "X-Private-Reader-Request": "same-origin"
      },
      body: JSON.stringify({
        invitation,
        session_id: exchange.sessionId,
        session_secret: exchange.sessionSecret
      })
    });
    if (response.status !== 204) {
      if (response.status === 403) {
        throw new ReaderError("The Reader could not verify this browser request. Open this page at its Reader HTTPS address and try again.", undefined, "session-origin-rejected");
      }
      if ([400, 401, 409].includes(response.status)) {
        throw new ReaderError("This invitation can’t be used. Ask the person who sent it for a new one.", undefined, "invalid-invite");
      }
      if (response.status === 429) throw new ReaderError("Please wait a moment, then try the invitation again.", undefined, "invite-throttled");
      throw new ReaderError("The Reader service could not open this invitation. Try again.");
    }
    state.pendingBrowserExchange = null;
    input.value = "";
    el("inviteStatus").textContent = "";
    await bootstrap();
  } catch (error) {
    if (error instanceof ReaderError && error.kind === "invalid-invite") {
      state.pendingBrowserExchange = null;
      input.value = "";
    }
    el("inviteStatus").textContent = error instanceof ReaderError
      ? error.message
      : "The invitation could not be opened. Check your connection and try again.";
    setConnection("signed-out", "Enter an invitation to open your library.");
  } finally {
    form.removeAttribute("aria-busy");
    button.disabled = false;
  }
}

async function signOutBrowser() {
  const button = el("signOutButton");
  button.disabled = true;
  try {
    const response = await sessionFetch(`${WEB_SESSION_URL}/logout`, {
      method: "POST",
      headers: {
        Accept: "application/json",
        "Content-Type": "application/json",
        "X-Private-Reader-Request": "same-origin"
      },
      body: "{}"
    });
    if (response.status === 403) {
      throw new ReaderError("The Reader could not verify this browser request. Open this page at its Reader HTTPS address and try again.", undefined, "session-origin-rejected");
    }
    if (response.status !== 204) throw new ReaderError("Could not sign out. Try again.");
    el("settingsDialog").close();
    showInvitation("You have signed out of this browser.");
  } catch (error) {
    el("settingsResult").dataset.state = "error";
    el("settingsResult").textContent = error instanceof ReaderError ? error.message : "Could not sign out. Try again.";
  } finally {
    button.disabled = false;
  }
}

function setConnected() {
  const count = state.byTitle.size.toLocaleString();
  document.body.dataset.auth = "connected";
  el("welcomeView").hidden = true;
  setReaderView("library");
  setConnection("connected", `Reader library ready · ${count} works`);
  el("welcomeCopy").textContent = "Choose a work from the library, then select a section to read.";
  el("invitePanel").hidden = true;
  el("libraryStatus").textContent = "Choose a book to begin reading.";
  el("workCount").textContent = `${count} catalog works`;
  el("librarySearch").disabled = false;
  renderLibrary();
}

async function bootstrap() {
  document.body.dataset.auth = "checking";
  el("welcomeView").hidden = false;
  el("invitePanel").hidden = true;
  setConnection("checking", "Opening Reader…");
  try {
    if (!await browserSessionIsActive()) {
      showInvitation();
      return;
    }
    state.browserSessionActive = true;
    document.body.dataset.auth = "connected";
    el("welcomeView").hidden = true;
    setReaderView("library");
    syncSessionControls();
    await loadPins();
    el("librarySearch").disabled = false;
    el("workCount").textContent = `${state.byTitle.size.toLocaleString()} catalog works`;
    renderLibrary();
    try {
      await fetchCatalog();
      setConnected();
      showContinueButton();
    } catch (error) {
      if (isSessionError(error)) {
        showInvitation(error.message);
        return;
      }
      state.catalogReady = false;
      reportError(error, "libraryStatus");
      el("libraryStatus").textContent = "The library could not be opened. Try again.";
      renderLibrary();
    }
  } catch (error) {
    if (isSessionError(error)) {
      showInvitation(error.message);
      return;
    }
    document.body.dataset.auth = "error";
    state.browserSessionActive = false;
    el("welcomeView").hidden = true;
    el("librarySearch").disabled = true;
    el("workCount").textContent = "—";
    reportError(error, "libraryStatus");
    renderLibraryUnavailable();
  }
}

function renderLibraryUnavailable() {
  const list = el("libraryList");
  list.replaceChildren();
  const message = document.createElement("p");
  message.className = "library-empty";
  message.textContent = "Your library is unavailable right now. Check your internet connection and try again.";
  const button = document.createElement("button");
  button.className = "secondary-button";
  button.textContent = "Try again";
  button.addEventListener("click", () => { void bootstrap(); });
  list.append(message, button);
}

function renderLibrary() {
  if (!state.pins) return renderLibraryUnavailable();
  const query = el("librarySearch").value.trim().toLocaleLowerCase();
  const list = el("libraryList");
  list.replaceChildren();
  const count = state.byTitle.size.toLocaleString();
  const path = ["All books", ...state.catalogTrail.map(item => item.category)].join(" / ");
  el("libraryPath").childNodes[0].nodeValue = `${path} · `;
  el("workCount").textContent = `${count} catalog works`;
  if (query) {
    const works = [...state.byTitle.values()].filter(work => {
      const searchable = `${work.title} ${work.heTitle || ""} ${(work.categories || []).join(" ")}`.toLocaleLowerCase();
      return searchable.includes(query);
    }).sort((left, right) => left.title.localeCompare(right.title));
    const group = document.createElement("ul");
    group.className = "book-list";
    for (const work of works.slice(0, 300)) group.append(makeWorkButton(work));
    list.append(group);
    if (works.length > 300) {
      const message = document.createElement("p");
      message.className = "library-empty";
      message.textContent = `Showing the first 300 of ${works.length.toLocaleString()} matches. Add more words to narrow the search.`;
      list.append(message);
    } else if (!works.length) {
      const message = document.createElement("p");
      message.className = "library-empty";
      message.textContent = "No verified titles match that search.";
      list.append(message);
    }
    return;
  }
  const nodes = pinnedCatalogNodes(state.catalogTrail.at(-1)?.nodes || state.catalogToc || []);
  const ul = document.createElement("ul");
  ul.className = "book-list";
  for (const node of nodes.slice(0, 300)) {
    if (node.kind === "work") ul.append(makeWorkButton(node.work));
    else ul.append(makeCategoryButton(node));
  }
  list.append(ul);
  if (nodes.length > 300) {
    const message = document.createElement("p");
    message.className = "library-empty";
    message.textContent = `${(nodes.length - 300).toLocaleString()} more items. Search to find a title.`;
    list.append(message);
  } else if (!nodes.length) {
    const message = document.createElement("p");
    message.className = "library-empty";
    message.textContent = "No verified works are listed in this section.";
    list.append(message);
  }
}

function pinnedCatalogNodes(nodes) {
  if (!Array.isArray(nodes)) return [];
  const presence = catalogPinnedPresenceMap();
  const output = [];
  for (const node of nodes) {
    if (!node || typeof node !== "object") continue;
    if (Array.isArray(node.contents)) {
      if (presence.get(node.contents) === true) output.push({
        kind: "category",
        category: typeof node.category === "string" ? node.category : "Other works",
        heCategory: typeof node.heCategory === "string" ? node.heCategory : "",
        nodes: node.contents
      });
      continue;
    }
    const work = state.byTitle.get(node.title);
    if (work) output.push({ kind: "work", work });
  }
  return output;
}

function catalogHasPinnedWork(nodes) {
  if (!Array.isArray(nodes)) return false;
  return catalogPinnedPresenceMap().get(nodes) === true;
}

function catalogPinnedPresenceMap() {
  const cached = state.catalogPinnedPresence;
  if (cached?.catalog === state.catalogToc && cached.byTitle === state.byTitle) return cached.presence;
  const presence = new WeakMap();
  const visit = nodes => {
    if (!Array.isArray(nodes)) return false;
    let hasPinnedWork = false;
    for (const node of nodes) {
      if (!node || typeof node !== "object") continue;
      const nodeHasPinnedWork = Array.isArray(node.contents)
        ? visit(node.contents)
        : state.byTitle.has(node.title);
      presence.set(node, nodeHasPinnedWork);
      if (nodeHasPinnedWork) hasPinnedWork = true;
    }
    presence.set(nodes, hasPinnedWork);
    return hasPinnedWork;
  };
  visit(state.catalogToc || []);
  state.catalogPinnedPresence = { catalog: state.catalogToc, byTitle: state.byTitle, presence };
  return presence;
}

function makeCategoryButton(category) {
  const li = document.createElement("li");
  const button = document.createElement("button");
  button.type = "button";
  button.className = "book-button category-button";
  const name = document.createElement("span");
  name.className = "book-name";
  name.textContent = `▸ ${category.category}`;
  button.append(name);
  if (category.heCategory) {
    const hebrew = document.createElement("span");
    hebrew.className = "book-hebrew";
    hebrew.lang = "he";
    hebrew.dir = "rtl";
    hebrew.textContent = category.heCategory;
    button.append(hebrew);
  }
  button.addEventListener("click", () => {
    state.catalogTrail.push(category);
    setReaderView("library");
    renderLibrary();
  });
  li.append(button);
  return li;
}

function makeWorkButton(work) {
  const li = document.createElement("li");
  const button = document.createElement("button");
  button.type = "button";
  button.className = "book-button";
  button.dataset.title = work.title;
  if (state.activeWork?.pin.title === work.title) button.setAttribute("aria-current", "page");
  const name = document.createElement("span");
  name.className = "book-name";
  name.textContent = work.title;
  button.append(name);
  if (work.heTitle) {
    const hebrew = document.createElement("span");
    hebrew.className = "book-hebrew";
    hebrew.lang = "he";
    hebrew.dir = "rtl";
    hebrew.textContent = work.heTitle;
    button.append(hebrew);
  }
  button.addEventListener("click", () => openWork(work.title));
  li.append(button);
  return li;
}

function pinnedEdition(workPin, key) {
  if (workPin.key === key) return { key, sha256: workPin.sha256 };
  return workPin.editions.find(edition => edition.key === key) || null;
}

async function loadMetadata(workPin, key = workPin.key) {
  if (!/^[a-f0-9]{24}$/.test(key)) throw new ReaderError("The selected work has an invalid metadata key.");
  const pinned = pinnedEdition(workPin, key);
  if (!pinned || !/^[a-f0-9]{64}$/.test(pinned.sha256 || "")) throw new ReaderError("This edition is outside the verified local library pins.");
  const url = new URL(`${LIBRARY_ASSET_ROOT}${key}.json`, location.origin);
  const bytes = await requestBytes(url, { accept: "application/json", limit: MAX_METADATA_BYTES });
  if (await sha256(bytes) !== pinned.sha256) throw new ReaderError("Library metadata digest mismatch. No work metadata was accepted.");
  let metadata;
  try { metadata = JSON.parse(decode(bytes)); }
  catch (error) { if (error instanceof ReaderError) throw error; throw new ReaderError("Verified work metadata could not be parsed.", error); }
  if (metadata.title !== workPin.title || !Array.isArray(metadata.sections) || !Array.isArray(metadata.versions)) {
    throw new ReaderError("The selected metadata does not match its pinned work identity.");
  }
  if (metadata.edition_id && metadata.edition_id !== key) throw new ReaderError("The metadata edition identity differs from its pinned key.");
  return metadata;
}

async function openWork(title) {
  const pin = state.byTitle.get(title);
  if (!pin) return showToast("That work is outside the verified library.");
  el("welcomeView").hidden = true;
  el("readerView").hidden = true;
  el("workView").hidden = false;
  el("workTitle").textContent = pin.title;
  el("workHebrewTitle").textContent = pin.heTitle || "";
  el("workCategory").textContent = (pin.categories || []).join(" · ");
  el("sectionsList").replaceChildren();
  el("sectionCount").textContent = "Loading verified work metadata…";
  state.activeWork = { pin, metadata: null };
  setReaderView("work");
  state.activeSectionIndex = -1;
  renderLibrary();
  el("appTitle").focus({ preventScroll: true });
  try {
    const metadata = await loadMetadata(pin);
    state.activeWork.metadata = metadata;
    renderSections();
  } catch (error) {
    if (isSessionError(error)) {
      showInvitation(error.message);
      return;
    }
    el("sectionCount").textContent = "Metadata unavailable";
    el("sectionsList").replaceChildren();
    const item = document.createElement("p");
    item.className = "empty-state";
    item.textContent = "This work could not be opened. Try again or contact your inviter if the problem continues.";
    el("sectionsList").append(item);
  }
}

function renderSections() {
  const metadata = state.activeWork?.metadata;
  if (!metadata) return;
  const sections = metadata.sections;
  el("sectionCount").textContent = state.catalogReady
    ? `${sections.length.toLocaleString()} sections`
    : `${sections.length.toLocaleString()} pinned sections · text server unavailable`;
  el("sectionSearch").value = "";
  const draw = () => {
    const term = el("sectionSearch").value.trim().toLocaleLowerCase();
    const list = el("sectionsList");
    list.replaceChildren();
    let matches = 0;
    sections.forEach((section, index) => {
      const ref = typeof section.ref === "string" ? section.ref : "";
      const address = ref;
      if (term && !`${ref} ${address}`.toLocaleLowerCase().includes(term)) return;
      matches += 1;
      const button = document.createElement("button");
      button.type = "button";
      button.className = "section-card";
      button.disabled = !state.catalogReady;
      if (!state.catalogReady) button.title = "The verified text API is not connected.";
      const main = document.createElement("span");
      // Match the native section list, which keeps the full reference even
      // when metadata provides a shorter address for API navigation.
      main.textContent = ref || address || `Section ${index + 1}`;
      const arrow = document.createElement("small");
      arrow.setAttribute("aria-hidden", "true");
      arrow.textContent = "→";
      button.append(main, arrow);
      button.addEventListener("click", () => openSection(index));
      list.append(button);
    });
    el("sectionsEmpty").hidden = matches > 0;
  };
  el("sectionSearch").oninput = draw;
  el("readFirstButton").disabled = sections.length === 0 || !state.catalogReady;
  if (!state.catalogReady) el("readFirstButton").title = "The verified text API is not connected.";
  else el("readFirstButton").removeAttribute("title");
  draw();
}

function sectionVersionPins(metadata, sectionPin) {
  if (!Array.isArray(sectionPin.versions) || sectionPin.versions.length > 13) throw new ReaderError("The section has an invalid version pin list.");
  const rows = sectionPin.versions.map(versionPin => {
    const index = Number(versionPin.v);
    const version = metadata.versions[index];
    if (!version || !/^[a-f0-9]{64}$/.test(versionPin.sha256 || "")) throw new ReaderError("The section has an invalid edition identity pin.");
    return { versionPin, version };
  });
  if (!rows.length) throw new ReaderError("This section has no verified edition text.");
  return rows;
}

function requestVersions(section, rows) {
  if (Array.isArray(section.request_versions) && section.request_versions.length > 0) {
    if (section.request_versions.length > 13 || section.request_versions.some(value => typeof value !== "string" || value.length > 512)) {
      throw new ReaderError("This section has an invalid exact-edition request list.");
    }
    return section.request_versions;
  }
  return rows.map(({ version }) => typeof version.request === "string" ? version.request : `${version.language}|${version.edition}`);
}

function textRequestPath(reference, versions) {
  const params = new URLSearchParams();
  params.set("fill_in_missing_segments", "0");
  for (const version of versions) params.append("version", version);
  return `/api/v3/texts/${encodeURIComponent(reference.replaceAll(" ", "_"))}?${params.toString()}`;
}

function companionPinFor(metadata, section, versionPins) {
  const selectedHebrew = versionPins.find(({ version }) => version.slot === "he" && version.actual === "he");
  const sha256 = SHABBAT_VOCALIZED_COMPANION_PINS[section.ref];
  if (metadata.title !== "Shabbat" || selectedHebrew?.version.edition !== "Wikisource Talmud Bavli" || !sha256) return null;
  return {
    edition: SHABBAT_VOCALIZED_COMPANION_EDITION,
    request: `hebrew|${SHABBAT_VOCALIZED_COMPANION_EDITION}`,
    sha256
  };
}

function normalizedCompanionWord(value) {
  return String(value || "")
    .normalize("NFD")
    .replace(/[\u0591-\u05c7]/gu, "")
    .replace(/[^\u05d0-\u05ea]/gu, "");
}

function companionWordParts(source) {
  return sourceWordParts(source).filter(parts => normalizedCompanionWord(sourceWordValue(parts)));
}

function alignCompanionRows(rows, companionRows) {
  const aligned = new Map();
  for (const row of rows) {
    const selectedWords = companionWordParts(row.hebrew);
    const sourceWords = companionWordParts(companionRows.get(row.reference) || "");
    if (selectedWords.length !== sourceWords.length || selectedWords.some((parts, index) =>
      normalizedCompanionWord(sourceWordValue(parts)) !== normalizedCompanionWord(sourceWordValue(sourceWords[index])))) return null;
    aligned.set(row.reference, sourceWords);
  }
  return aligned;
}

function selectedSlot(verified) {
  const hebrew = verified.find(item => item.identity.slot === "he" && item.actual === "he");
  const english = verified.find(item => item.identity.slot === "en" && item.actual === "en");
  return { hebrew, english };
}

function flattenText(value, base, output, budget) {
  if (Array.isArray(value)) {
    if (budget.count + value.length > 20_000) throw new ReaderError("This section exceeds the reader verse limit.");
    for (let index = 0; index < value.length; index += 1) flattenText(value[index], `${base}:${index + 1}`, output, budget);
    return;
  }
  if (value === null) return;
  if (typeof value !== "string" && typeof value !== "number" && typeof value !== "boolean") throw new ReaderError("The server returned an unsupported text value.");
  const text = String(value);
  budget.count += 1;
  if (budget.count > 20_000 || new TextEncoder().encode(text).length > 1_000_000) throw new ReaderError("This section exceeds the reader text limits.");
  output.set(base, text);
}

function addressCompare(left, right, base) {
  const a = left.slice(base.length).split(":").filter(Boolean).map(part => Number(part));
  const b = right.slice(base.length).split(":").filter(Boolean).map(part => Number(part));
  for (let index = 0; index < Math.min(a.length, b.length); index += 1) {
    if (a[index] !== b[index]) return a[index] - b[index];
  }
  return a.length - b.length;
}

async function fetchVerifiedSection(metadata, sectionIndex) {
  if (!state.catalogReady) throw new ReaderError("The server catalog is not verified yet. No text was requested or accepted.");
  const section = metadata.sections[sectionIndex];
  if (!section || typeof section.ref !== "string" || !section.ref || section.ref.length > 360 || section.ref.includes("/")) {
    throw new ReaderError("This section has an invalid reference.");
  }
  const versionPins = sectionVersionPins(metadata, section);
  const ref = typeof section.request === "string" ? section.request : section.ref;
  if (ref.length > 360 || ref.includes("/")) throw new ReaderError("This section cannot be addressed by the reader API.");
  const companionPin = companionPinFor(metadata, section, versionPins);
  const path = textRequestPath(ref, requestVersions(section, versionPins));
  const fetchTextResponse = async requestPath => {
    const bytes = await requestBytes(apiUrl(requestPath), { accept: "application/json", limit: MAX_RESPONSE_BYTES, timeout: 30_000 });
    let textResponse;
    try { textResponse = JSON.parse(decode(bytes)); }
    catch (error) { if (error instanceof ReaderError) throw error; throw new ReaderError("The section response is not valid JSON.", error); }
    if (textResponse.ref !== section.ref || textResponse.indexTitle !== metadata.title || textResponse.isSpanning !== false || textResponse.error) {
      throw new ReaderError("The server response does not match the selected work and section. No text was accepted.");
    }
    return textResponse;
  };
  const response = await fetchTextResponse(path);
  if (!Array.isArray(response.versions) || response.versions.length !== versionPins.length) throw new ReaderError("The server returned a different set of text editions. No text was accepted.");
  const verified = [];
  for (const { versionPin, version } of versionPins) {
    const actualMatches = response.versions.filter(candidate => candidate.versionTitle === version.edition && candidate.language === version.language && (candidate.actualLanguage || candidate.language) === version.actual);
    if (actualMatches.length !== 1) throw new ReaderError("An exact pinned text edition is missing or duplicated. No text was accepted.");
    const candidate = actualMatches[0];
    const digest = await treeDigest(candidate.text);
    if (digest !== versionPin.sha256) throw new ReaderError("Source text digest mismatch. No text was accepted.");
    verified.push({ identity: version, actual: candidate.actualLanguage || candidate.language, text: candidate.text });
  }
  let companionText = null;
  if (companionPin) {
    const companionPath = textRequestPath(ref, [companionPin.request]);
    const companionResponse = await fetchTextResponse(companionPath);
    if (!Array.isArray(companionResponse.versions) || companionResponse.versions.length !== 1) {
      throw new ReaderError("The server returned an unexpected vocalized-source edition set. No text was accepted.");
    }
    const matches = companionResponse.versions.filter(candidate => candidate.versionTitle === companionPin.edition && candidate.language === "he" && (candidate.actualLanguage || candidate.language) === "he");
    if (matches.length !== 1) throw new ReaderError("The pinned vocalized transliteration source is missing or duplicated. No text was accepted.");
    companionText = matches[0].text;
    if (await treeDigest(companionText) !== companionPin.sha256) throw new ReaderError("The vocalized transliteration source digest does not match its pin. No text was accepted.");
  }
  const { hebrew, english } = selectedSlot(verified);
  const hebrewRows = new Map();
  const englishRows = new Map();
  const budget = { count: 0 };
  if (hebrew) flattenText(hebrew.text, section.ref, hebrewRows, budget);
  if (english) flattenText(english.text, section.ref, englishRows, budget);
  const references = [...new Set([...hebrewRows.keys(), ...englishRows.keys()])].sort((a, b) => addressCompare(a, b, section.ref));
  if (!references.length) throw new ReaderError("This verified section contains no text.");
  const rows = references.map(reference => ({ reference, hebrew: hebrewRows.get(reference) || "", english: englishRows.get(reference) || "" }))
    .filter(row => row.hebrew || row.english);
  let alignedCompanionRows = null;
  if (companionPin) {
    const companionHebrewRows = new Map();
    flattenText(companionText, section.ref, companionHebrewRows, { count: 0 });
    alignedCompanionRows = alignCompanionRows(rows, companionHebrewRows);
    if (!alignedCompanionRows) throw new ReaderError("The pinned vocalized source does not preserve the selected Hebrew word order and row starts. No text was accepted.");
  }
  const provenPairs = await fetchVerifiedWordPairs(metadata, section, versionPins, rows).catch(() => new Map());
  const transliterator = rows.some(row => row.hebrew.trim()) ? await loadTransliterator() : null;
  return Promise.all(rows.map(async row => {
    const proven = provenPairs.get(row.reference);
    const hebrewParts = sourceWordParts(row.hebrew);
    const hebrewWords = hebrewParts.map(sourceWordValue);
    const companionWords = alignedCompanionRows?.get(row.reference);
    const hasCantillation = hebrewWords.some(word => /[\u0591-\u05af\u05bd]/u.test(word));
    // The plain projection preserves verified proof pairs. Trope display is
    // projected from the same source word boundaries, so it cannot shift the
    // Hebrew-to-transliteration word map. Only marked source words need the
    // second WASM pass.
    const transliterationSources = companionWords ? companionWords.map(sourceWordValue) : hebrewWords;
    const generatedPlain = !proven && transliterator
      ? await Promise.all(transliterationSources.map(word => transliterateVerse(transliterator, word.replace(/[\u0591-\u05af\u05bd]/gu, ""))))
      : null;
    if (companionPin && !proven && !hasValidWordPair(hebrewParts, generatedPlain || [])) {
      throw new ReaderError("The pinned vocalized source did not produce a complete one-to-one transliteration map. No text was accepted.");
    }
    const transliterationWords = proven || generatedPlain || [];
    const transliterationCantillationWords = hasCantillation && transliterator
      ? await Promise.all(hebrewWords.map(word => transliterateVerse(transliterator, word)))
      : transliterationWords.slice();
    return {
      ...row,
      transliterationWords,
      transliterationCantillationWords,
      transliteration: transliterationWords.join(" "),
      alignmentSource: proven ? "verified-word-proof" : companionPin ? "verified-vocalized-companion" : "generated-word-pair"
    };
  }));
}

function canonicalJson(value) {
  if (Array.isArray(value)) return `[${value.map(canonicalJson).join(",")}]`;
  if (value && typeof value === "object") {
    return `{${Object.keys(value).sort().map(key => `${JSON.stringify(key)}:${canonicalJson(value[key])}`).join(",")}}`;
  }
  return JSON.stringify(value);
}

function hasValidWordPair(hebrewWords, latinWords) {
  return hebrewWords.length > 0 && hebrewWords.length === latinWords.length && hebrewWords.every((word, index) => {
    const source = sourceWordValue(word).trim();
    const latin = String(latinWords[index] || "").trim();
    if (!source || !latin || /[\u0590-\u05ff]/u.test(latin)) return false;
    const sourceParts = source.split("־").filter(Boolean);
    const latinParts = latin.split(/[־\s]+/u).filter(Boolean);
    // Android treats a maqaf compound as one source token. Its transliterator
    // may retain maqaf in the marked projection or emit spaces in the plain
    // projection, so allow those internal separators only when every source
    // component still has exactly one Latin component.
    return latinParts.length === 1 || (sourceParts.length === latinParts.length &&
      source.split("־").every(part => part.trim()) && latin.split(/[־\s]+/u).every(part => part.trim()));
  });
}

async function fetchVerifiedWordPairs(metadata, section, versionPins, rows) {
  const hebrewPin = versionPins.find(({ version }) => version.slot === "he" && version.actual === "he");
  const edition = hebrewPin?.version.edition;
  const pinned = edition && metadata.proofs?.[edition];
  if (!edition || !pinned || typeof pinned !== "object" || Array.isArray(pinned)) return new Map();
  const candidates = [];
  for (const row of rows) {
    if (!row.hebrew) continue;
    if (section.proof_ref && !row.reference.startsWith(section.ref)) continue;
    const reference = section.proof_ref
      ? `${section.proof_ref}${row.reference.slice(section.ref.length)}`
      : row.reference;
    if (!/^[a-f0-9]{64}$/.test(pinned[reference] || "") || reference.length > 1024 || /[\u0000-\u001f\u007f]/u.test(reference)) continue;
    candidates.push({ row, reference, digest: pinned[reference] });
  }
  const accepted = new Map();
  for (let cursor = 0; cursor < candidates.length;) {
    const batch = [];
    while (cursor < candidates.length && batch.length < 32) {
      const candidate = candidates[cursor];
      const next = [...batch.map(item => item.reference), candidate.reference];
      if (JSON.stringify(next).length > 1000) break;
      batch.push(candidate);
      cursor += 1;
    }
    if (!batch.length) { cursor += 1; continue; }
    const refs = batch.map(item => item.reference);
    const query = new URLSearchParams({ book: metadata.title, edition, refs: JSON.stringify(refs) });
    const url = apiUrl(`/api/private-reader/word-pairs?${query.toString()}`);
    if (`${url.pathname}${url.search}`.length > 16_000) continue;
    const bytes = await requestBytes(url, { accept: "application/json", limit: MAX_WORD_PAIR_BYTES, timeout: 30_000 });
    let response;
    try { response = JSON.parse(decode(bytes)); } catch { continue; }
    if (response.schema !== 1 || response.release !== WORD_PAIR_RELEASE || response.book !== metadata.title || response.edition !== edition || response.available !== true || !response.records || typeof response.records !== "object" || Array.isArray(response.records)) continue;
    for (const candidate of batch) {
      const record = response.records[candidate.reference];
      if (!record || typeof record !== "object" || Array.isArray(record)) continue;
      const hebrew = record.h;
      const latin = record.l;
      if (record.ref !== candidate.reference || !Array.isArray(hebrew) || !Array.isArray(latin) || hebrew.length > 4096 || latin.length !== hebrew.length || record.n !== hebrew.length) continue;
      if (hebrew.some(word => typeof word !== "string" || word.length > 4096 || /\s/u.test(word)) || latin.some(word => typeof word !== "string" || word.length > 1024 || /\s/u.test(word))) continue;
      if (await sha256(transliterationEncoder.encode(hebrew.join(" "))) !== record.input ||
          await sha256(transliterationEncoder.encode(latin.join(" "))) !== record.latin_SHA256 ||
          await sha256(transliterationEncoder.encode(canonicalJson(record))) !== candidate.digest) continue;
      const sourceWords = sourceWordTexts(candidate.row.hebrew);
      if (sourceWords.length !== hebrew.length || sourceWords.some((word, index) => word !== hebrew[index])) continue;
      if (!hasValidWordPair(sourceWordParts(candidate.row.hebrew), latin)) continue;
      accepted.set(candidate.row.reference, latin.slice());
    }
  }
  return accepted;
}

let transliteratorPromise = null;
function loadTransliterator() {
  if (!transliteratorPromise) transliteratorPromise = (async () => {
    const bytes = await requestBytes(new URL("./transliteration.wasm", location.href).href, {
      accept: "application/wasm",
      limit: 5_000_000,
      timeout: 20_000
    });
    const { instance } = await WebAssembly.instantiate(bytes, {});
    const api = instance.exports;
    if (!(api.memory instanceof WebAssembly.Memory) || typeof api.reader_alloc !== "function" ||
        typeof api.reader_dealloc !== "function" || typeof api.reader_transliterate !== "function") {
      throw new ReaderError("The local transliteration engine has an unsupported interface.");
    }
    return api;
  })();
  return transliteratorPromise;
}

const transliterationEncoder = new TextEncoder();
const transliterationDecoder = new TextDecoder();
function plainText(source) {
  const parsed = new DOMParser().parseFromString(source, "text/html");
  parsed.body.querySelectorAll("script,style,iframe,object,embed,svg,math,template").forEach(node => node.remove());
  return parsed.body.textContent || "";
}

function transliterateVerse(api, source) {
  const input = transliterationEncoder.encode(source);
  if (!input.length) return "";
  const inputPtr = api.reader_alloc(input.length);
  if (!inputPtr) throw new ReaderError("The local transliteration engine could not allocate memory.");
  let packed = 0n;
  try {
    new Uint8Array(api.memory.buffer, inputPtr, input.length).set(input);
    packed = api.reader_transliterate(inputPtr, input.length);
  } finally {
    api.reader_dealloc(inputPtr, input.length);
  }
  if (!packed) return "";
  const resultPtr = Number(packed & 0xffffffffn);
  const resultLength = Number(packed >> 32n);
  if (!resultPtr || !resultLength) return "";
  try {
    return transliterationDecoder.decode(new Uint8Array(api.memory.buffer, resultPtr, resultLength));
  } finally {
    api.reader_dealloc(resultPtr, resultLength);
  }
}

async function openSection(index) {
  if (!state.activeWork?.metadata || !Number.isInteger(index) || index < 0 || index >= state.activeWork.metadata.sections.length) return;
  const alignmentWarning = el("printAlignmentWarning");
  if (alignmentWarning) {
    alignmentWarning.hidden = true;
    delete alignmentWarning.dataset.screenVisible;
  }
  el("readerView")?.removeAttribute("data-print-alignment-error");
  enterReadingFullscreen();
  hideReaderControls();
  state.activeSectionIndex = index;
  state.activeRows = [];
  const section = state.activeWork.metadata.sections[index];
  resetCommentary(section.ref);
  const reference = section.ref;
  el("workView").hidden = true;
  el("welcomeView").hidden = true;
  el("readerView").hidden = false;
  setReaderView("reader");
  el("passageWork").textContent = state.activeWork.pin.title;
  el("passageReference").textContent = reference;
  el("passageContent").replaceChildren();
  el("readerNotice").hidden = true;
  el("readerStatus").textContent = "Opening this section…";
  el("readerStatus").hidden = false;
  setReaderControls();
  try {
    await loadLayoutPlanner();
    state.activeRows = await fetchVerifiedSection(state.activeWork.metadata, index);
    el("readerStatus").textContent = "";
    el("readerStatus").hidden = true;
    state.printSettings.rangeStart = Math.min(state.printSettings.rangeStart, Math.max(0, state.activeRows.length - 1));
    state.printSettings.rangeEnd = Math.min(state.printSettings.rangeEnd, Math.max(0, state.activeRows.length - 1));
    syncPrintControls();
    renderPassage();
    void startCommentaryDiscovery();
    saveLastLocation(state.activeWork.pin.title, index);
    window.scrollTo({ top: 0, behavior: "instant" });
  } catch (error) {
    if (error instanceof ReaderError && error.kind === "layout") {
      el("passageContent").replaceChildren();
      el("readerStatus").textContent = error.message;
      el("readerStatus").hidden = false;
      state.activeRows = [];
      syncPrintControls();
      return;
    }
    el("readerStatus").textContent = "";
    el("readerStatus").hidden = true;
    if (isSessionError(error)) {
      showInvitation(error.message);
      return;
    }
    el("passageContent").replaceChildren();
    el("readerNotice").textContent = "This section could not be opened. Try again or contact your inviter if the problem continues.";
    el("readerNotice").hidden = false;
    state.activeRows = [];
    syncPrintControls();
    state.commentary.status = "error";
    state.commentary.error = "Open the passage before loading its commentary.";
    updateCommentaryPanel();
  }
}

function appendSafeSource(target, source) {
  const parsed = new DOMParser().parseFromString(source, "text/html");
  const allowed = new Map([["B", "strong"], ["STRONG", "strong"], ["I", "em"], ["EM", "em"], ["U", "u"]]);
  const blocked = new Set(["SCRIPT", "STYLE", "IFRAME", "OBJECT", "EMBED", "SVG", "MATH", "TEMPLATE"]);
  const copy = (node, parent) => {
    if (node.nodeType === Node.TEXT_NODE) {
      parent.append(document.createTextNode(node.nodeValue || ""));
      return;
    }
    if (node.nodeType !== Node.ELEMENT_NODE) return;
    if (blocked.has(node.tagName)) return;
    const tag = allowed.get(node.tagName);
    if (tag) {
      const child = document.createElement(tag);
      parent.append(child);
      for (const nested of node.childNodes) copy(nested, child);
      return;
    }
    for (const nested of node.childNodes) copy(nested, parent);
  };
  for (const node of parsed.body.childNodes) copy(node, target);
}

function commentaryStorageKey() {
  return `${COMMENTARY_KEY_PREFIX}${encodeURIComponent(state.apiOrigin)}`;
}

function readCommentarySelection() {
  try {
    const value = JSON.parse(localStorage.getItem(commentaryStorageKey()) || "[]");
    if (!Array.isArray(value)) return new Set();
    return new Set(value.filter(title => typeof title === "string" && title.length > 0 && title.length <= 300));
  } catch { return new Set(); }
}

function saveCommentarySelection() {
  try { localStorage.setItem(commentaryStorageKey(), JSON.stringify([...state.commentary.selected])); }
  catch { showToast("The browser could not save commentary source choices."); }
}

function resetCommentary(reference) {
  const generation = state.commentary.generation + 1;
  state.commentary = {
    generation,
    ref: String(reference || ""),
    status: reference ? "discovering" : "idle",
    links: [],
    sources: [],
    selected: readCommentarySelection(),
    notes: [],
    skipped: 0,
    error: "",
    selectionVersion: 0,
    pending: null,
    pendingVersion: -1,
    discoveryPromise: null,
    unavailable: 0
  };
  updateCommentaryPanel();
}

function updateCommentaryPanel() {
  const panel = el("readerMenuCommentaryPanel");
  const button = el("readerMenuCommentary");
  const status = el("readerMenuCommentaryStatus");
  const sourceList = el("readerMenuCommentarySources");
  const retry = el("readerMenuCommentaryRetry");
  if (!panel || !button || !status || !sourceList || !retry) return;
  const commentary = state.commentary;
  button.disabled = !commentary.ref || !state.activeRows.length;
  const messages = {
    idle: "Open a passage to find its linked commentary.",
    discovering: "Finding linked commentary…",
    loading: "Loading selected commentary from pinned editions…",
    ready: commentary.sources.length
      ? "Select sources to include. Their text is loaded only from pinned editions."
      : commentary.unavailable
        ? "Linked commentary exists, but its sources are not in this pinned library."
        : "No pinned commentary sources are linked to this section."
  };
  status.textContent = commentary.status === "error"
    ? commentary.error || "Linked commentary could not be loaded."
    : messages[commentary.status] || "";
  retry.hidden = commentary.status !== "error";
  sourceList.replaceChildren();
  for (const title of commentary.sources) {
    const label = document.createElement("label");
    label.className = "reader-menu-commentary-source";
    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    checkbox.checked = commentary.selected.has(title);
    checkbox.disabled = commentary.status === "discovering";
    checkbox.addEventListener("change", () => {
      if (checkbox.checked) commentary.selected.add(title);
      else commentary.selected.delete(title);
      commentary.selectionVersion += 1;
      commentary.notes = [];
      commentary.error = "";
      commentary.pending = null;
      commentary.pendingVersion = -1;
      saveCommentarySelection();
      if (commentary.selected.size) {
        commentary.status = "loading";
        updateCommentaryPanel();
        void loadSelectedCommentary();
      } else {
        commentary.status = "ready";
        updateCommentaryPanel();
      }
    });
    const name = document.createElement("span");
    name.textContent = title;
    label.append(checkbox, name);
    sourceList.append(label);
  }
  if (commentary.status === "ready" && commentary.selected.size && commentary.notes.length) {
    status.textContent = `Loaded ${commentary.notes.reduce((sum, note) => sum + note.rows.length, 0)} commentary paragraphs from pinned editions.`;
  }
  button.setAttribute("aria-expanded", String(!panel.hidden));
}

function isSafeLinkedReference(value) {
  return typeof value === "string" && value.length > 0 && value.length <= 360 &&
    !value.includes("/") && !/[\u0000-\u001f\u007f]/u.test(value);
}

function numericCommentaryReferenceRange(reference) {
  const range = reference.match(/^(.+?)([:.])([1-9]\d*)-([1-9]\d*)$/u);
  if (!range) return null;
  const first = Number(range[3]);
  const last = Number(range[4]);
  if (!Number.isSafeInteger(first) || !Number.isSafeInteger(last) || last < first || last - first > 512) return null;
  return { prefix: range[1], separator: range[2], first, last };
}

function matchingCommentaryAnchorReferences(anchorRef, references) {
  if (typeof anchorRef !== "string" || anchorRef.length === 0 || anchorRef.length > 360 ||
      /[\u0000-\u001f\u007f]/u.test(anchorRef)) return [];
  if (references.has(anchorRef)) return [anchorRef];
  const range = numericCommentaryReferenceRange(anchorRef);
  if (!range) return [];
  const prefix = range.prefix;
  const separator = range.separator;
  const matches = [];
  if (references.has(prefix)) matches.push(prefix);
  for (let segment = range.first; segment <= range.last; segment += 1) {
    const reference = `${prefix}${separator}${segment}`;
    if (references.has(reference)) matches.push(reference);
  }
  return matches;
}

function matchingCommentarySourceRows(sourceRef, rows) {
  if (typeof sourceRef !== "string" || sourceRef.length === 0 || sourceRef.length > 360 ||
      /[\u0000-\u001f\u007f]/u.test(sourceRef)) return [];
  const direct = rows.filter(row => row.reference === sourceRef || row.reference.startsWith(`${sourceRef}:`));
  if (direct.length) return direct;
  const range = numericCommentaryReferenceRange(sourceRef);
  if (!range) return [];
  const matchingPrefixes = new Set();
  for (let segment = range.first; segment <= range.last; segment += 1) {
    matchingPrefixes.add(`${range.prefix}${range.separator}${segment}`);
  }
  return rows.filter(row => [...matchingPrefixes].some(prefix =>
    row.reference === prefix || row.reference.startsWith(`${prefix}:`)));
}

function startCommentaryDiscovery(retry = false) {
  const commentary = state.commentary;
  if (!commentary.ref) return Promise.resolve();
  if (commentary.discoveryPromise && !retry) return commentary.discoveryPromise;
  if (retry) {
    commentary.generation += 1;
    commentary.discoveryPromise = null;
    commentary.pending = null;
    commentary.notes = [];
  }
  const generation = commentary.generation;
  commentary.status = "discovering";
  commentary.error = "";
  updateCommentaryPanel();
  const request = (async () => {
    try {
      const ref = commentary.ref.replaceAll(" ", "_");
      const bytes = await requestBytes(apiUrl(`/api/related/${encodeURIComponent(ref)}`), {
        accept: "application/json", limit: MAX_COMMENTARY_BYTES, timeout: 30_000
      });
      const response = JSON.parse(decode(bytes));
      if (!response || typeof response !== "object" || Array.isArray(response) || !Array.isArray(response.links)) {
        throw new ReaderError("The Reader service returned invalid linked commentary metadata.");
      }
      const activeReferences = new Set(state.activeRows.map(row => row.reference));
      const orderedReferences = new Map(state.activeRows.map((row, index) => [row.reference, index]));
      const links = [];
      const seen = new Set();
      let unavailable = 0;
      for (const link of response.links) {
        if (!link || typeof link !== "object" || link.type !== "commentary") continue;
        const anchorRef = link.anchorRef;
        const sourceRef = link.sourceRef;
        const title = link.index_title;
        const matchingAnchors = matchingCommentaryAnchorReferences(anchorRef, activeReferences);
        if (!matchingAnchors.length || !isSafeLinkedReference(sourceRef) ||
            typeof title !== "string" || title.length === 0 || title.length > 300) continue;
        if (!(sourceRef.startsWith(`${title} `) || sourceRef.startsWith(`${title}, `))) continue;
        if (!state.byTitle.has(title)) {
          unavailable += 1;
          continue;
        }
        const key = `${anchorRef}\n${title}\n${sourceRef}`;
        if (seen.has(key)) continue;
        seen.add(key);
        links.push({
          anchorRef,
          sourceRef,
          indexTitle: title,
          firstActiveRow: Math.min(...matchingAnchors.map(reference => orderedReferences.get(reference)))
        });
        if (links.length > MAX_COMMENTARY_LINKS) throw new ReaderError("This section has too many linked commentary entries for print footers.");
      }
      if (generation !== state.commentary.generation || commentary.ref !== state.commentary.ref) return;
      links.sort((left, right) => (left.firstActiveRow - right.firstActiveRow) ||
        left.indexTitle.localeCompare(right.indexTitle) || left.sourceRef.localeCompare(right.sourceRef));
      commentary.links = links.map(({ firstActiveRow, ...link }) => link);
      commentary.sources = [...new Set(links.map(link => link.indexTitle))].sort((left, right) => left.localeCompare(right));
      commentary.selected = new Set([...commentary.selected].filter(title => commentary.sources.includes(title)));
      commentary.unavailable = unavailable;
      commentary.status = "ready";
      commentary.error = "";
      saveCommentarySelection();
      updateCommentaryPanel();
      if (commentary.selected.size) void loadSelectedCommentary();
    } catch (error) {
      if (generation !== state.commentary.generation || commentary.ref !== state.commentary.ref) return;
      commentary.status = "error";
      commentary.error = error instanceof ReaderError ? error.message : "Linked commentary could not be loaded.";
      commentary.links = [];
      commentary.sources = [];
      commentary.notes = [];
      updateCommentaryPanel();
    }
  })();
  commentary.discoveryPromise = request;
  return request;
}

function matchingCommentarySection(metadata, sourceRef) {
  let selected = -1;
  let longest = -1;
  for (const [index, section] of metadata.sections.entries()) {
    if (!section || typeof section.ref !== "string") continue;
    if ((sourceRef === section.ref || sourceRef.startsWith(`${section.ref}:`)) && section.ref.length > longest) {
      selected = index;
      longest = section.ref.length;
    }
  }
  return selected;
}

function loadSelectedCommentary() {
  const commentary = state.commentary;
  const generation = commentary.generation;
  const selectionVersion = commentary.selectionVersion;
  if (!commentary.selected.size) {
    commentary.notes = [];
    commentary.status = "ready";
    updateCommentaryPanel();
    return Promise.resolve();
  }
  if (commentary.pending && commentary.pendingVersion === selectionVersion) return commentary.pending;
  commentary.status = "loading";
  commentary.error = "";
  commentary.notes = [];
  updateCommentaryPanel();
  let task;
  task = (async () => {
    try {
      const metadataByTitle = new Map();
      const sectionRows = new Map();
      const notes = [];
      let paragraphCount = 0;
      let byteCount = 0;
      const selectedLinks = commentary.links.filter(link => commentary.selected.has(link.indexTitle));
      if (!selectedLinks.length) throw new ReaderError("No selected commentary links are available in this section.");
      for (const link of selectedLinks) {
        if (generation !== state.commentary.generation || selectionVersion !== state.commentary.selectionVersion) return;
        const pin = state.byTitle.get(link.indexTitle);
        if (!pin) throw new ReaderError("A selected commentary source is outside the verified library pins.");
        let metadata = metadataByTitle.get(link.indexTitle);
        if (!metadata) {
          metadata = await loadMetadata(pin);
          if (metadata.title !== link.indexTitle) throw new ReaderError("Pinned commentary metadata has a different work title.");
          metadataByTitle.set(link.indexTitle, metadata);
        }
        const sectionIndex = matchingCommentarySection(metadata, link.sourceRef);
        if (sectionIndex < 0) throw new ReaderError("A selected commentary reference is not covered by its pinned metadata.");
        const sectionKey = `${link.indexTitle}\n${sectionIndex}`;
        let rows = sectionRows.get(sectionKey);
        if (!rows) {
          rows = await fetchVerifiedSection(metadata, sectionIndex);
          sectionRows.set(sectionKey, rows);
        }
        const matchingRows = matchingCommentarySourceRows(link.sourceRef, rows);
        if (!matchingRows.length) throw new ReaderError("Pinned commentary text does not contain a linked reference.");
        for (const row of matchingRows) {
          paragraphCount += 1;
          byteCount += new TextEncoder().encode(`${row.hebrew || ""}\n${row.english || ""}`).byteLength;
          if (paragraphCount > MAX_COMMENTARY_PARAGRAPHS || byteCount > MAX_COMMENTARY_BYTES) {
            throw new ReaderError("Selected commentary exceeds the print footer size limit.");
          }
        }
        notes.push({ anchorRef: link.anchorRef, sourceTitle: link.indexTitle, sourceRef: link.sourceRef, rows: matchingRows });
      }
      if (generation !== state.commentary.generation || selectionVersion !== state.commentary.selectionVersion) return;
      commentary.notes = notes;
      commentary.status = "ready";
      commentary.error = "";
      updateCommentaryPanel();
    } catch (error) {
      if (generation !== state.commentary.generation || selectionVersion !== state.commentary.selectionVersion) return;
      commentary.notes = [];
      commentary.status = "error";
      commentary.error = error instanceof ReaderError ? error.message : "Pinned commentary text could not be loaded.";
      updateCommentaryPanel();
    } finally {
      if (commentary.pending === task) {
        commentary.pending = null;
        commentary.pendingVersion = -1;
      }
    }
  })();
  commentary.pending = task;
  commentary.pendingVersion = selectionVersion;
  return task;
}

let readerControlsTimer = 0;
let readerTapAt = 0;
let readerTapCount = 0;
let readerTapX = 0;
let readerTapY = 0;
let readerPointer = null;
let readerFullscreenRequest = null;
let readerFullscreenExitRequested = false;
let readerPrintHandoff = false;
let readerPrintLayoutActive = false;
let preparedPrintSnapshot = null;
let readerTouchGesture = null;
let readerFlingFrame = 0;
let readerReflowTimer = 0;
let lastScreenPassageWidth = 0;
let readerReflowAnchor = null;
let readerViewportResizePending = false;

function showReaderControls() {
  if (el("readerView")?.hidden) return;
  rememberPassageViewportAnchor();
  const progress = el("readerProgress");
  updateReaderProgress();
  if (!progress || progress.hidden) return;
  progress.dataset.visible = "true";
  clearTimeout(readerControlsTimer);
  readerControlsTimer = setTimeout(() => { progress.dataset.visible = "false"; }, 1100);
}

function hideReaderControls() {
  clearTimeout(readerControlsTimer);
  const progress = el("readerProgress");
  if (progress) progress.dataset.visible = "false";
  document.body.dataset.readerControls = "hidden";
}

function enterReadingFullscreen() {
  if (document.fullscreenElement) {
    readerFullscreenExitRequested = false;
    return;
  }
  if (!document.fullscreenEnabled || !document.documentElement.requestFullscreen) return;
  readerFullscreenExitRequested = false;
  if (readerFullscreenRequest) return;
  try {
    readerFullscreenRequest = Promise.resolve(document.documentElement.requestFullscreen({ navigationUI: "hide" }));
    readerFullscreenRequest.then(() => {
      readerFullscreenRequest = null;
      if (readerFullscreenExitRequested && document.fullscreenElement) document.exitFullscreen().catch(() => {});
    }).catch(() => { readerFullscreenRequest = null; });
  } catch { /* Browsers without an immersive fullscreen mode keep the standalone layout. */ }
}

function leaveReadingFullscreen() {
  readerFullscreenExitRequested = true;
  if (!document.fullscreenElement || !document.exitFullscreen) return;
  try {
    const exit = document.exitFullscreen();
    exit?.catch(() => {});
  } catch { /* Fullscreen may already have ended after an OS gesture. */ }
}

function touchScrollTarget(eventTarget) {
  if (!(eventTarget instanceof Element)) return null;
  const target = eventTarget.closest("#passageContent, #flickTest");
  if (!target) return null;
  return target.id === "flickTest" ? target : window;
}

function stopReaderFling() {
  if (!readerFlingFrame) return;
  cancelAnimationFrame(readerFlingFrame);
  readerFlingFrame = 0;
}

function scrollTouchTarget(target, delta) {
  if (target === window) {
    const before = window.scrollY;
    window.scrollBy(0, delta);
    return window.scrollY - before;
  }
  const before = target.scrollTop;
  target.scrollTop = clamp(before + delta, 0, target.scrollHeight - target.clientHeight);
  return target.scrollTop - before;
}

function startReaderFling(target, velocity) {
  stopReaderFling();
  if (!Number.isFinite(velocity) || Math.abs(velocity) < .12) return;
  let previous = performance.now();
  const step = now => {
    const elapsed = Math.min(40, Math.max(1, now - previous));
    previous = now;
    const moved = scrollTouchTarget(target, velocity * elapsed);
    if (Math.abs(moved) < .5) {
      readerFlingFrame = 0;
      return;
    }
    const friction = clamp(state.settings.flickFriction, .5, 2);
    velocity *= Math.pow(.985, elapsed / 16 * friction);
    if (Math.abs(velocity) < .025) {
      readerFlingFrame = 0;
      return;
    }
    readerFlingFrame = requestAnimationFrame(step);
  };
  readerFlingFrame = requestAnimationFrame(step);
}

function touchDistance(first, second) {
  return Math.max(1, Math.hypot(first.clientX - second.clientX, first.clientY - second.clientY));
}

function beginReaderPinch(touches, target) {
  const first = touches[0];
  const second = touches[1];
  const focusX = (first.clientX + second.clientX) / 2;
  const focusY = (first.clientY + second.clientY) / 2;
  const row = document.elementFromPoint(focusX, focusY)?.closest(".verse-row");
  readerTouchGesture = {
    mode: "pinch", target, startDistance: touchDistance(first, second), startSize: state.readerSize,
    reference: row?.dataset.reference || "", rowTop: row?.getBoundingClientRect().top ?? 0,
    focusX, focusY
  };
  readerTapCount = 0;
  stopReaderFling();
}

function resizeReaderTextAt(size, focusX, focusY) {
  const next = Math.round(clamp(size, .5, 4) * 32) / 32;
  if (next === state.readerSize) return;
  const gesture = readerTouchGesture;
  const reference = document.elementFromPoint(focusX, focusY)?.closest(".verse-row")?.dataset.reference || gesture?.reference;
  const oldRow = reference ? Array.from(el("passageContent").querySelectorAll(".verse-row")).find(row => row.dataset.reference === reference) : null;
  const oldTop = oldRow?.getBoundingClientRect().top ?? gesture?.rowTop ?? 0;
  const scrollTop = window.scrollY;
  state.readerSize = next;
  try { localStorage.setItem(READER_SIZE_KEY, String(state.readerSize)); }
  catch { /* Keep the active pinch usable when browser storage is disabled. */ }
  syncTrackSizeControls();
  renderPassage();
  const newRow = reference ? Array.from(el("passageContent").querySelectorAll(".verse-row")).find(row => row.dataset.reference === reference) : null;
  if (newRow) {
    const shift = newRow.getBoundingClientRect().top - oldTop;
    window.scrollTo({ top: Math.max(0, scrollTop + shift), behavior: "instant" });
    if (gesture) gesture.rowTop = newRow.getBoundingClientRect().top;
  }
}

function visiblePassageAnchor() {
  const content = el("passageContent");
  if (!content) return null;
  let firstVisible = null;
  for (const row of content.querySelectorAll(".verse-row")) {
    const bounds = row.getBoundingClientRect();
    if (bounds.bottom > 0 && bounds.top < window.innerHeight) {
      const anchor = { reference: row.dataset.reference || "", top: bounds.top };
      if (!firstVisible) firstVisible = anchor;
      if (bounds.top >= 0) return anchor;
    }
  }
  return firstVisible;
}

function rememberPassageViewportAnchor() {
  if (readerViewportResizePending || readerPrintLayoutActive || el("readerView")?.hidden ||
      window.matchMedia?.("print")?.matches) return;
  const anchor = visiblePassageAnchor();
  if (anchor?.reference) readerReflowAnchor = anchor;
}

function reflowPassageForViewport() {
  updateReaderProgress();
  readerViewportResizePending = true;
  const rememberedAnchor = readerReflowAnchor;
  const rememberedRow = rememberedAnchor?.reference
    ? Array.from(el("passageContent")?.querySelectorAll(".verse-row") || [])
      .find(row => row.dataset.reference === rememberedAnchor.reference)
    : null;
  const rememberedBounds = rememberedRow?.getBoundingClientRect();
  const anchor = rememberedRow && rememberedBounds.bottom > 0 && rememberedBounds.top < window.innerHeight
    ? { reference: rememberedAnchor.reference, top: rememberedBounds.top }
    : visiblePassageAnchor();
  clearTimeout(readerReflowTimer);
  readerReflowTimer = window.setTimeout(() => {
    readerReflowTimer = 0;
    const reader = el("readerView");
    const content = el("passageContent");
    const width = content?.clientWidth || window.innerWidth;
    if (reader?.hidden || !state.activeRows.length || readerPrintLayoutActive ||
        window.matchMedia?.("print")?.matches || width <= 0 || lastScreenPassageWidth <= 0 ||
        Math.abs(width - lastScreenPassageWidth) < 1) {
      readerViewportResizePending = false;
      rememberPassageViewportAnchor();
      return;
    }

    renderPassage();
    if (anchor?.reference) {
      const preserveAnchor = corrections => {
        const next = Array.from(content.querySelectorAll(".verse-row"))
          .find(row => row.dataset.reference === anchor.reference);
        if (!next) {
          readerViewportResizePending = false;
          rememberPassageViewportAnchor();
          return;
        }
        const top = next.getBoundingClientRect().top;
        const shift = top - anchor.top;
        if (Math.abs(shift) > 0.25 && corrections < 3) {
          const scrollTop = window.scrollY;
          const targetScrollTop = Math.max(0, scrollTop + shift);
          if (Math.abs(targetScrollTop - scrollTop) > 0.25) {
            window.scrollTo({ top: targetScrollTop, behavior: "instant" });
          }
          window.requestAnimationFrame(() => preserveAnchor(corrections + 1));
          return;
        }
        readerReflowAnchor = { reference: anchor.reference, top };
        window.requestAnimationFrame(() => {
          if (readerReflowTimer === 0) readerViewportResizePending = false;
        });
      };
      window.requestAnimationFrame(() => preserveAnchor(0));
      return;
    }
    readerViewportResizePending = false;
    rememberPassageViewportAnchor();
  }, 120);
}

function beginReaderTouch(event) {
  const target = touchScrollTarget(event.target);
  if (!target) return;
  stopReaderFling();
  if (event.touches.length >= 2) {
    beginReaderPinch(event.touches, target);
    return;
  }
  const touch = event.changedTouches[0];
  readerTouchGesture = {
    mode: "pending", target, startX: touch.clientX, startY: touch.clientY,
    lastY: touch.clientY, lastTime: performance.now(), velocity: 0
  };
}

function moveReaderTouch(event) {
  let gesture = readerTouchGesture;
  if (!gesture) return;
  if (event.touches.length >= 2) {
    if (gesture.mode !== "pinch") {
      beginReaderPinch(event.touches, gesture.target);
      gesture = readerTouchGesture;
    }
    if (event.cancelable) event.preventDefault();
    const first = event.touches[0];
    const second = event.touches[1];
    const focusX = (first.clientX + second.clientX) / 2;
    const focusY = (first.clientY + second.clientY) / 2;
    resizeReaderTextAt(gesture.startSize * touchDistance(first, second) / gesture.startDistance, focusX, focusY);
    return;
  }
  if (gesture.mode === "pinch") return;
  const touch = event.touches[0];
  if (!touch) return;
  const dy = touch.clientY - gesture.startY;
  const dx = touch.clientX - gesture.startX;
  if (gesture.mode === "pending" && Math.abs(dy) > 8 && Math.abs(dy) > Math.abs(dx) * 1.2) {
    gesture.mode = "scroll";
    gesture.lastY = gesture.startY;
    gesture.lastTime = performance.now();
  }
  if (gesture.mode !== "scroll") return;
  if (event.cancelable) event.preventDefault();
  const now = performance.now();
  const delta = gesture.lastY - touch.clientY;
  const elapsed = Math.max(1, now - gesture.lastTime);
  if (Math.abs(delta) > 0) {
    const actual = scrollTouchTarget(gesture.target, delta);
    gesture.velocity = gesture.velocity * .35 + actual / elapsed * .65;
  }
  gesture.lastY = touch.clientY;
  gesture.lastTime = now;
}

function finishReaderTouch(event) {
  const gesture = readerTouchGesture;
  if (!gesture) return;
  if (event.touches.length === 1 && gesture.mode === "pinch") {
    const touch = event.touches[0];
    readerTouchGesture = {
      mode: "pending", target: gesture.target, startX: touch.clientX, startY: touch.clientY,
      lastY: touch.clientY, lastTime: performance.now(), velocity: 0
    };
    return;
  }
  if (event.touches.length > 0) return;
  readerTouchGesture = null;
  if (gesture.mode === "scroll") startReaderFling(gesture.target, gesture.velocity);
}

function cancelReaderTouch() {
  readerTouchGesture = null;
  stopReaderFling();
}

function updateReaderProgress() {
  const progress = el("readerProgress");
  const thumb = el("readerProgressThumb");
  if (!progress || !thumb || el("readerView")?.hidden) return;
  const scroller = document.scrollingElement;
  const viewport = window.innerHeight;
  const fullHeight = scroller?.scrollHeight || viewport;
  const scrollable = Math.max(0, fullHeight - viewport);
  if (!scrollable) {
    progress.hidden = true;
    return;
  }
  progress.hidden = false;
  const railHeight = progress.clientHeight;
  const thumbHeight = Math.min(railHeight, Math.max(34, railHeight * viewport / fullHeight));
  const thumbTravel = Math.max(0, railHeight - thumbHeight);
  const scrollTop = scroller?.scrollTop || window.scrollY;
  thumb.style.height = `${thumbHeight}px`;
  thumb.style.transform = `translateY(${thumbTravel * Math.min(1, scrollTop / scrollable)}px)`;
}

function beginReaderTap(event) {
  if (el("readerView")?.hidden || !(event.target instanceof Element) || event.target.closest("button, a, input, select, textarea, label")) return;
  if (readerPointer) {
    readerPointer = null;
    readerTapCount = 0;
    return;
  }
  readerPointer = { id: event.pointerId, x: event.clientX, y: event.clientY, time: performance.now(), moved: false };
}

function moveReaderTap(event) {
  if (!readerPointer || event.pointerId !== readerPointer.id) return;
  if (Math.hypot(event.clientX - readerPointer.x, event.clientY - readerPointer.y) > 12) {
    readerPointer.moved = true;
    readerTapCount = 0;
  }
}

function endReaderTap(event) {
  if (!readerPointer || event.pointerId !== readerPointer.id) return;
  const tap = readerPointer;
  readerPointer = null;
  if (tap.moved || Math.hypot(event.clientX - tap.x, event.clientY - tap.y) > 12 || performance.now() - tap.time > 260) {
    readerTapCount = 0;
    return;
  }
  const now = performance.now();
  const dx = event.clientX - readerTapX;
  const dy = event.clientY - readerTapY;
  if (readerTapCount === 0 || now - readerTapAt > 330 || dx * dx + dy * dy > 55 * 55) readerTapCount = 0;
  if (!el("settingsDialog").open) enterReadingFullscreen();
  readerTapAt = now;
  readerTapX = event.clientX;
  readerTapY = event.clientY;
  if (++readerTapCount >= 3) {
    readerTapCount = 0;
    readerPointer = null;
    hideReaderControls();
    if (el("settingsDialog").open) el("settingsDialog").close();
    else openSettings();
  }
}

function leaveReaderTap() {
  readerPointer = null;
  readerTapCount = 0;
}

function graphemeCount(value) {
  if (typeof Intl.Segmenter === "function") {
    const segmenter = new Intl.Segmenter(undefined, { granularity: "grapheme" });
    let count = 0;
    for (const _ of segmenter.segment(value)) count += 1;
    return count;
  }
  return Array.from(value).length;
}

function hebrewVerseNumber(value) {
  let number = value;
  let output = "";
  for (const [amount, letter] of [[400, "ת"], [300, "ש"], [200, "ר"], [100, "ק"]]) {
    while (number >= amount) {
      output += letter;
      number -= amount;
    }
  }
  if (number === 15) {
    output += "טו";
    number = 0;
  } else if (number === 16) {
    output += "טז";
    number = 0;
  }
  for (const [amount, letter] of [
    [90, "צ"], [80, "פ"], [70, "ע"], [60, "ס"], [50, "נ"], [40, "מ"],
    [30, "ל"], [20, "כ"], [10, "י"], [9, "ט"], [8, "ח"], [7, "ז"],
    [6, "ו"], [5, "ה"], [4, "ד"], [3, "ג"], [2, "ב"], [1, "א"]
  ]) {
    while (number >= amount) {
      output += letter;
      number -= amount;
    }
  }
  const letters = Array.from(output);
  if (letters.length === 1) return `${output}׳`;
  if (letters.length > 1) return `${letters.slice(0, -1).join("")}״${letters.at(-1)}`;
  return output;
}

function verseMarker(reference, index, track) {
  const address = String(reference || "").trim().split(/\s+/).at(-1) || "";
  const components = address.split(":");
  const numbers = components.map(value => /^\d+$/.test(value) ? Number(value) : NaN);
  const valid = numbers.map(value => Number.isSafeInteger(value) && value >= 1 && value <= 9999);
  const label = value => track === 0 ? hebrewVerseNumber(value) : String(value);
  if (components.length > 1 && valid.every(Boolean)) {
    return numbers.map(value => track === 0 ? label(value).replace(/[׳״]/g, "") : label(value)).join(".");
  }
  if (track !== 0 && components.length > 1 && /[ab]$/i.test(components[0])) return components.join(".");
  const last = numbers.at(-1);
  const number = Number.isSafeInteger(last) && last >= 1 && last <= 9999 ? last : index + 1;
  return label(number);
}

function appendVerseMarker(target, value) {
  const marker = document.createElement("span");
  marker.className = "verse-marker";
  marker.setAttribute("aria-hidden", "true");
  marker.textContent = value;
  target.append(marker);
}

function sourceWordTexts(source) {
  return sourceWordParts(source).map(sourceWordValue);
}

function sourceWordParts(source) {
  const parsed = new DOMParser().parseFromString(String(source || ""), "text/html");
  const allowed = new Map([["B", "strong"], ["STRONG", "strong"], ["I", "em"], ["EM", "em"], ["U", "u"]]);
  const blocked = new Set(["SCRIPT", "STYLE", "IFRAME", "OBJECT", "EMBED", "SVG", "MATH", "TEMPLATE"]);
  const words = [];
  let current = [];
  const finish = () => {
    if (current.length) words.push(current);
    current = [];
  };
  const addText = (text, tags) => {
    for (const token of text.match(/[\u00a0]|[^\s\u00a0]+|\s+/gu) || []) {
      if (/^\s+$/u.test(token)) {
        finish();
      } else {
        current.push({ text: token, tags });
      }
    }
  };
  const visit = (node, tags = []) => {
    if (node.nodeType === Node.TEXT_NODE) {
      addText(node.nodeValue || "", tags);
      return;
    }
    if (node.nodeType !== Node.ELEMENT_NODE) return;
    if (blocked.has(node.tagName)) return;
    if (node.tagName === "BR") {
      finish();
      return;
    }
    const tag = allowed.get(node.tagName);
    for (const child of node.childNodes) visit(child, tag ? [...tags, tag] : tags);
  };
  for (const node of parsed.body.childNodes) visit(node);
  finish();
  return words;
}

function sourceWordValue(parts) {
  return parts.map(part => part.text).join("");
}

const LAYOUT_WASM_URL = "./layout-wasm/reader_layout_wasm.wasm";
const MAX_LAYOUT_INPUT_BYTES = 4_000_000;
const MAX_LAYOUT_OUTPUT_BYTES = 8_000_000;
const LAYOUT_UNAVAILABLE_MESSAGE = "The shared Reader layout engine is unavailable. Refresh this page; if it still fails, contact your Reader service operator.";
let layoutPlannerApi = null;
let layoutPlannerPromise = null;
let lastPassageLayoutPlan = null;
let lastPassageLayoutRequest = null;

async function instantiateLayoutPlanner(bytes) {
  try {
    // The planner is larger than Chrome's synchronous main-thread compile
    // limit. Compile asynchronously so initialization remains supported on
    // mobile browsers without weakening the fail-closed interface checks.
    const module = await WebAssembly.compile(bytes);
    const instance = await WebAssembly.instantiate(module, {});
    const api = instance.exports;
    if (!(api.memory instanceof WebAssembly.Memory) || typeof api.reader_alloc !== "function" ||
        typeof api.reader_dealloc !== "function" || typeof api.reader_layout !== "function") {
      throw new Error("The shared layout module exports an unsupported interface.");
    }
    layoutPlannerApi = api;
    return api;
  } catch (error) {
    throw new ReaderError(LAYOUT_UNAVAILABLE_MESSAGE, error, "layout");
  }
}

async function loadLayoutPlanner() {
  if (layoutPlannerApi) return layoutPlannerApi;
  if (!layoutPlannerPromise) {
    layoutPlannerPromise = requestBytes(new URL(LAYOUT_WASM_URL, location.href).href, {
      accept: "application/wasm",
      limit: 12_000_000,
      timeout: 30_000
    }).then(instantiateLayoutPlanner).catch(error => {
      layoutPlannerPromise = null;
      if (error instanceof ReaderError && error.kind === "layout") throw error;
      throw new ReaderError(LAYOUT_UNAVAILABLE_MESSAGE, error, "layout");
    });
  }
  return layoutPlannerPromise;
}

function runLayoutPlanner(request) {
  const api = layoutPlannerApi;
  if (!api) throw new ReaderError(LAYOUT_UNAVAILABLE_MESSAGE, undefined, "layout");
  const input = transliterationEncoder.encode(JSON.stringify(request));
  if (!input.length || input.length > MAX_LAYOUT_INPUT_BYTES) {
    throw new ReaderError("This section is too large for the shared Reader layout engine.", undefined, "layout");
  }
  const inputPtr = api.reader_alloc(input.length);
  if (!inputPtr) throw new ReaderError("The shared Reader layout engine could not allocate its input.", undefined, "layout");
  let packed = 0n;
  try {
    new Uint8Array(api.memory.buffer, inputPtr, input.length).set(input);
    packed = api.reader_layout(inputPtr, input.length);
  } catch (error) {
    throw new ReaderError("The shared Reader layout engine could not plan this section.", error, "layout");
  } finally {
    api.reader_dealloc(inputPtr, input.length);
  }
  if (typeof packed !== "bigint" || packed === 0n) {
    throw new ReaderError("The shared Reader layout engine returned no plan.", undefined, "layout");
  }
  const outputPtr = Number(packed & 0xffffffffn);
  const outputLength = Number(packed >> 32n);
  if (!outputPtr || !outputLength || outputLength > MAX_LAYOUT_OUTPUT_BYTES ||
      outputPtr + outputLength > api.memory.buffer.byteLength) {
    throw new ReaderError("The shared Reader layout engine returned an invalid plan buffer.", undefined, "layout");
  }
  let result;
  try {
    result = JSON.parse(transliterationDecoder.decode(new Uint8Array(api.memory.buffer, outputPtr, outputLength)));
  } catch (error) {
    throw new ReaderError("The shared Reader layout engine returned invalid plan data.", error, "layout");
  } finally {
    api.reader_dealloc(outputPtr, outputLength);
  }
  if (result?.error) throw new ReaderError(`The shared Reader layout engine could not plan this section: ${String(result.error)}`, undefined, "layout");
  return result;
}

function richLayoutSource(words) {
  let text = "";
  let byteOffset = 0;
  const segments = [];
  const sourceWords = [];
  const bold = [];
  for (const [wordIndex, parts] of words.entries()) {
    if (wordIndex > 0) {
      const start = text.length;
      text += " ";
      segments.push({ start, end: text.length, text: " ", tags: [] });
      byteOffset += 1;
    }
    const wordStart = text.length;
    for (const part of parts) {
      const value = String(part.text || "");
      if (!value) continue;
      const start = text.length;
      text += value;
      const end = text.length;
      const tags = Array.isArray(part.tags) ? part.tags.filter(tag => ["strong", "em", "u"].includes(tag)) : [];
      segments.push({ start, end, text: value, tags });
      const bytes = transliterationEncoder.encode(value).length;
      if (tags.includes("strong")) bold.push({ start: byteOffset, end: byteOffset + bytes });
      byteOffset += bytes;
    }
    if (text.length > wordStart) sourceWords.push({ start: wordStart, end: text.length, text: text.slice(wordStart) });
  }
  return { text, segments, bold, words: sourceWords };
}

function normalizedLayoutWord(value) {
  return String(value || "").replace(/[\u200e\u200f\u2066-\u2069]/gu, "").normalize("NFC");
}

function layoutSourceRangeForWords(source, cursor, plannedText) {
  const plannedWords = String(plannedText || "").trim().split(/[\s\u00a0]+/u).filter(Boolean);
  const nextCursor = { word: Number(cursor?.word) || 0, offset: Number(cursor?.offset) || 0 };
  if (!plannedWords.length) return { start: 0, end: 0, nextCursor, insertedHyphens: 0 };
  let start = null;
  let end = null;
  let insertedHyphens = 0;
  for (const plannedWord of plannedWords) {
    const word = source.words[nextCursor.word];
    if (!word || nextCursor.offset < 0 || nextCursor.offset >= word.text.length) return null;
    const remaining = word.text.slice(nextCursor.offset);
    if (normalizedLayoutWord(remaining) === normalizedLayoutWord(plannedWord)) {
      start ??= word.start + nextCursor.offset;
      end = word.end;
      nextCursor.word += 1;
      nextCursor.offset = 0;
      continue;
    }

    const trailingHyphen = plannedWord.endsWith("-");
    const prefix = trailingHyphen ? plannedWord.slice(0, -1) : plannedWord;
    if (!prefix || prefix.length >= remaining.length ||
        !normalizedLayoutWord(remaining).startsWith(normalizedLayoutWord(prefix))) return null;
    start ??= word.start + nextCursor.offset;
    const sourceHyphen = trailingHyphen && /^[\-\u2010\u2011\u2012\u2013\u2014]/u.test(remaining.slice(prefix.length));
    const consumed = prefix.length + Number(sourceHyphen);
    end = word.start + nextCursor.offset + consumed;
    nextCursor.offset += consumed;
    if (trailingHyphen && !sourceHyphen) insertedHyphens += 1;
    if (nextCursor.offset >= word.text.length) {
      nextCursor.word += 1;
      nextCursor.offset = 0;
    }
  }
  return { start, end, nextCursor, insertedHyphens };
}

function appendMappedLayoutText(target, mapping, start, end) {
  for (const segment of mapping.segments) {
    const from = Math.max(start, segment.start);
    const to = Math.min(end, segment.end);
    if (from >= to) continue;
    let parent = target;
    for (const tag of segment.tags) {
      const nested = document.createElement(tag);
      parent.append(nested);
      parent = nested;
    }
    parent.append(document.createTextNode(segment.text.slice(from - segment.start, to - segment.start)));
  }
}

function validateLayoutPlan(plan, request) {
  if (!plan || plan.schema !== 1 || !Number.isFinite(plan.height) || plan.height < 0 ||
      !Array.isArray(plan.rows) || plan.rows.length > 50_000) {
    throw new ReaderError("The shared Reader layout engine returned a plan with an unsupported schema.", undefined, "layout");
  }
  const seen = new Set();
  for (const row of plan.rows) {
    if (!Number.isInteger(row?.verse) || row.verse < 0 || row.verse >= request.verses.length ||
        row.reference !== request.verses[row.verse].reference || ![0, 1, 2].includes(row.track) ||
        !Number.isInteger(row.row) || row.row < 0 || row.row >= 300 || typeof row.text !== "string" ||
        row.text.length > 50_000 || !Number.isFinite(row.x) || !Number.isFinite(row.baseline) ||
        !Number.isFinite(row.scale) || row.scale <= 0 || row.scale > 8) {
      throw new ReaderError("The shared Reader layout engine returned an invalid row placement.", undefined, "layout");
    }
    const key = `${row.verse}:${row.track}:${row.row}`;
    if (seen.has(key)) throw new ReaderError("The shared Reader layout engine returned a duplicate row placement.", undefined, "layout");
    seen.add(key);
  }
  return plan;
}

function layoutRequest(rows, widthOverride, baseSizeOverride, printLayout) {
  const content = el("passageContent");
  const computed = getComputedStyle(content);
  const screenDensity = clamp(Number(window.devicePixelRatio) || 1, 0.25, 8);
  const printing = Boolean(printLayout);
  const unitsPerCssPixel = printing ? 72 / 96 : screenDensity;
  const padding = printing ? 0 :
    (Number.parseFloat(computed.paddingLeft) || 0) + (Number.parseFloat(computed.paddingRight) || 0);
  const usableCssWidth = Math.max(16, (Number.isFinite(widthOverride) ? widthOverride : (content.clientWidth || window.innerWidth)) - padding);
  const rootSize = Number.parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
  const readerSizeCss = Number.isFinite(baseSizeOverride) && baseSizeOverride > 0
    ? baseSizeOverride : state.readerSize * rootSize;
  const columnMask = printing ? printLayout.columnMask : state.settings.columnMask;
  const requestedColumns = [1, 2, 4].map(bit => Boolean(columnMask & bit));
  if (!requestedColumns.some(Boolean)) throw new ReaderError("Select at least one reading column.", undefined, "layout");
  const availableColumns = [
    rows.some(row => plainText(String(row.hebrew || "")).trim()),
    rows.some(row => {
      const plainWords = Array.isArray(row.transliterationWords)
        ? row.transliterationWords.map(value => String(value || "")).filter(value => value.trim())
        : sourceWordTexts(row.transliteration);
      const displayWords = Array.isArray(row.transliterationCantillationWords)
        ? row.transliterationCantillationWords.map(value => String(value || "")).filter(value => value.trim())
        : plainWords;
      return (state.settings.transliterationCantillation && displayWords.length ? displayWords : plainWords).length > 0;
    }),
    rows.some(row => plainText(String(row.english || "")).trim())
  ];
  const selectedAvailable = requestedColumns.map((selected, track) => selected && availableColumns[track]);
  const columns = printing
    ? requestedColumns
    : selectedAvailable.some(Boolean) ? selectedAvailable : availableColumns;
  if (!columns.some(Boolean)) {
    throw new ReaderError(printing ? "The selected print columns contain no text." : "This section has no reading text available.", undefined, "layout");
  }

  let hebrewFont = 6;
  if (!printing && columns[0] && rows.some(row => plainText(String(row.hebrew || "")).trim())) {
    if (state.settings.hebrewFont === "ezra") hebrewFont = 6;
    else if (state.settings.hebrewFont === "ezra-regular") hebrewFont = 0;
    else {
      state.settings.hebrewFont = "ezra";
      hebrewFont = 6;
    }
  }

  const transliterationChoice = printing
    ? (printLayout.fontFamily === "serif" ? "trope-serif" : "trope-sans")
    : state.settings.transliterationFont;
  if (!["trope-sans", "trope-serif", "regular"].includes(transliterationChoice)) {
    throw new ReaderError("The selected transliteration font has no Android layout match. Choose Trope Sans, Trope Serif, or Regular in Reader settings.", undefined, "layout");
  }
  const face = transliterationChoice === "trope-serif" ? 1 : 0;
  const trope = printing
    ? Boolean(state.settings.transliterationCantillation)
    : Boolean(state.settings.transliterationCantillation && transliterationChoice !== "regular");
  const englishFont = (printing ? printLayout.fontFamily : state.settings.englishFont) === "serif" ? 5 : 1;
  const palette = profilePalette(state.settings.appearance.profiles[activeAppearanceIndex()]);
  const nativePalette = {
    paper: palette.paper,
    ink: palette.ink,
    accent: palette.accent,
    chapter: palette.chapter,
    menu_button: palette.menuButton,
    light: palette.light
  };
  const trackScales = printing
    ? printLayout.trackSizesPt.map(size => size / printLayout.baseSizePt)
    : state.settings.trackScales.slice();
  const layout = {
    // Print rendering uses a 14-point right-edge safety band because browser
    // font metrics can exceed the Rust planner's width by a few pixels.
    // Screen layout keeps its native 7-unit inset compensation unchanged.
    width: usableCssWidth * unitsPerCssPixel + (printing ? -14 : 14 * screenDensity),
    height: printing
      ? Math.max(1, (printLayout.contentHeightPt || 1000) + 14)
      : Math.max(1, window.innerHeight * screenDensity),
    size: printing ? printLayout.baseSizePt : readerSizeCss * screenDensity,
    density: printing ? 1 : screenDensity,
    face,
    trope,
    hebrew_font: hebrewFont,
    english_font: englishFont,
    columns,
    theme: palette.light ? 0 : 1
  };
  const options = {
    compression_limit: state.settings.englishCompressionEnabled ? state.settings.englishCompressionLimit : null,
    transliteration_compression_limit: state.settings.transliterationCompressionEnabled ? state.settings.transliterationCompressionLimit : null,
    english_hyphenation: Boolean(state.settings.englishHyphenation),
    track_scales: trackScales,
    palette: nativePalette,
    spacing: 1,
    color: palette.ink,
    column_gap_dp: state.settings.columnSpacing * (printing ? 72 / 96 : 1),
    line_scale: state.settings.lineSpacing
  };

  const sources = [];
  const verses = rows.map(row => {
    const hebrewWords = sourceWordParts(row.hebrew);
    const plainWords = Array.isArray(row.transliterationWords)
      ? row.transliterationWords.map(value => String(value || "")).filter(value => value.trim())
      : sourceWordTexts(row.transliteration);
    const displayWords = Array.isArray(row.transliterationCantillationWords)
      ? row.transliterationCantillationWords.map(value => String(value || "")).filter(value => value.trim())
      : plainWords.slice();
    const latinWords = trope && displayWords.length ? displayWords : plainWords;
    const englishWords = sourceWordParts(row.english);
    const source = [richLayoutSource(hebrewWords), richLayoutSource(latinWords.map(text => [{ text, tags: [] }])), richLayoutSource(englishWords)];
    sources.push(source);
    return {
      library_source: false,
      reference: String(row.reference || ""),
      hebrew: source[0].text,
      plain: plainWords.join(" "),
      display: displayWords.join(" "),
      english: source[2].text || null,
      english_edition: null,
      h_words: hebrewWords.map(sourceWordValue),
      section_label: null,
      l_plain: plainWords,
      l_display: displayWords,
      unavailable: null,
      vowel_eligibility: null,
      bold: source.map(track => track.bold),
      embedded_notes: [],
      footnotes: [[], [], []]
    };
  });
  return {
    request: { layout, options, verses, comments: [] },
    sources,
    unitsPerCssPixel,
    trackScales,
    columns,
    nativeSize: layout.size
  };
}

function showLayoutFailure(error) {
  const content = el("passageContent");
  content?.replaceChildren();
  if (content) {
    content.style.removeProperty("min-height");
    content.style.removeProperty("height");
  }
  const status = el("readerStatus");
  if (status) {
    status.textContent = error instanceof ReaderError && error.kind === "layout" ? error.message : LAYOUT_UNAVAILABLE_MESSAGE;
    status.hidden = false;
  }
  const notice = el("readerNotice");
  if (notice) {
    notice.textContent = "";
    notice.hidden = true;
  }
  return false;
}

function renderPassage(forceContinuous = false, widthOverride = null, baseSizeOverride = null, rowsOverride = null, printLayout = null) {
  void forceContinuous;
  const content = el("passageContent");
  const rows = Array.isArray(rowsOverride) ? rowsOverride : state.activeRows;
  const notice = el("readerNotice");
  state.settings.layout = "continuous";
  document.body.dataset.readingLayout = "continuous";
  lastPassageLayoutPlan = null;
  lastPassageLayoutRequest = null;
  if (!layoutPlannerApi) return showLayoutFailure(new ReaderError(LAYOUT_UNAVAILABLE_MESSAGE, undefined, "layout"));
  try {
    const specification = layoutRequest(rows, widthOverride, baseSizeOverride, printLayout);
    const plan = validateLayoutPlan(runLayoutPlanner(specification.request), specification.request);
    lastPassageLayoutPlan = plan;
    lastPassageLayoutRequest = specification.request;
    if (!Number.isFinite(widthOverride) && !printLayout) lastScreenPassageWidth = content.clientWidth || window.innerWidth;

    const plannedByVerse = Array.from({ length: rows.length }, () => [[], [], []]);
    for (const placement of plan.rows) plannedByVerse[placement.verse][placement.track].push(placement);
    const warnings = [];
    const unpairedReferences = [];
    const unavailableFallbackReferences = [];
    let englishCompressionFailure = false;
    let transliterationCompressionExceeded = false;
    const renderedContent = document.createDocumentFragment();
    const lineScale = clamp(Number(specification.request.options.line_scale) || 1.85, 1.25, 2.65);
    const nativeMinimumEnglishScale = specification.request.options.compression_limit === null
      ? 0 : 1 - Math.min(65, specification.request.options.compression_limit) / 100;
    const nativeMinimumTransliterationScale = specification.request.options.transliteration_compression_limit === null
      ? 0 : 1 - Math.min(65, specification.request.options.transliteration_compression_limit) / 100;
    const activeTracks = specification.columns.map((enabled, track) => enabled ? track : -1).filter(track => track >= 0);
    const acceptedGroups = [];
    const sourceCursors = rows.map(() => [{ word: 0, offset: 0 }, { word: 0, offset: 0 }, { word: 0, offset: 0 }]);

    for (const [verseIndex, verse] of specification.request.verses.entries()) {
      const tracks = plannedByVerse[verseIndex];
      for (const track of tracks) track.sort((left, right) => left.row - right.row);
      if (tracks.some((trackRows, track) => trackRows.length > 0 && !specification.columns[track])) {
        unavailableFallbackReferences.push(verse.reference || ("verse " + (verseIndex + 1)));
        continue;
      }
      const hasHebrew = Boolean(verse.hebrew.trim());
      const hasLatin = Boolean((specification.request.layout.trope ? verse.display : verse.plain)?.trim());
      const latinFallback = specification.columns[1] && !specification.columns[0] && hasHebrew && !hasLatin &&
        !(specification.columns[2] && Boolean(verse.english?.trim()));
      if (latinFallback) {
        unavailableFallbackReferences.push(verse.reference || ("verse " + (verseIndex + 1)));
        continue;
      }
      const pairedRequested = specification.columns[0] && specification.columns[1];
      let paired = false;
      if (pairedRequested && (hasHebrew || hasLatin)) {
        const hebrewWords = verse.h_words;
        const latinWords = specification.request.layout.trope ? verse.l_display : verse.l_plain;
        paired = hebrewWords.length > 0 && hebrewWords.length === latinWords.length &&
          hebrewWords.every((word, index) => String(word || "").trim() && String(latinWords[index] || "").trim() &&
            !/\s/u.test(String(latinWords[index] || "")) && !/[\u0590-\u05ff]/u.test(String(latinWords[index] || "")));
        const hebrewRows = tracks[0];
        const latinRows = tracks[1];
        paired = paired && hebrewRows.length === latinRows.length &&
          hebrewRows.every((row, index) => row.row === latinRows[index]?.row &&
            Math.abs(row.baseline - latinRows[index].baseline) <= 0.02);
        if (!paired) {
          unpairedReferences.push(verse.reference || ("verse " + (verseIndex + 1)));
          continue;
        }
      }
      // The native planner may append English-only continuation rows after
      // the paired Hebrew/transliteration rows when its compression floor is
      // reached. Keep validating the paired tracks above, then render those
      // continuation rows instead of rejecting the complete passage.
      for (const englishRow of tracks[2]) {
        if (englishRow.scale + 0.000001 < nativeMinimumEnglishScale) englishCompressionFailure = true;
      }
      for (const latinRow of tracks[1]) {
        if (latinRow.scale + 0.000001 < nativeMinimumTransliterationScale) transliterationCompressionExceeded = true;
      }
      const rowNumbers = new Set(tracks.flatMap(track => track.map(row => row.row)));
      if (!rowNumbers.size) {
        if (activeTracks.some(track => specification.sources[verseIndex][track].text)) {
          throw new ReaderError("The shared Reader layout engine omitted text from " + verse.reference + ".", undefined, "layout");
        }
        continue;
      }
      acceptedGroups.push({ verseIndex, verse, tracks, paired, rowNumbers: [...rowNumbers].sort((a, b) => a - b) });
    }

    const fontSizeFor = track => specification.nativeSize * specification.trackScales[track] / specification.unitsPerCssPixel;
    const baselineOffsetFor = track => fontSizeFor(track) * 0.79;
    let previousGroup = null;
    for (const group of acceptedGroups) {
      const { verseIndex, verse, tracks, paired, rowNumbers } = group;
      const allPlacements = tracks.flat();
      if (!allPlacements.length) continue;
      const firstBaseline = Math.min(...allPlacements.map(row => row.baseline));
      const lastBaseline = Math.max(...allPlacements.map(row => row.baseline));
      const maximumBaselineOffset = Math.max(...activeTracks.map(baselineOffsetFor));
      const linePitch = specification.nativeSize * lineScale;
      const rowHeightNative = Math.max(linePitch, lastBaseline - firstBaseline + linePitch);
      const row = document.createElement("section");
      row.className = "verse-row";
      row.dataset.reference = verse.reference;
      row.dataset.alignment = paired ? (rows[verseIndex].alignmentSource || "shared-rust-layout") : "shared-rust-layout";
      row.dataset.nativeFirstBaseline = String(firstBaseline);
      row.dataset.nativeLastBaseline = String(lastBaseline);
      row.style.position = "relative";
      row.style.display = "block";
      row.style.height = (rowHeightNative / specification.unitsPerCssPixel) + "px";
      row.style.marginBottom = "0";
      row.style.marginTop = previousGroup
        ? ((firstBaseline - maximumBaselineOffset * specification.unitsPerCssPixel -
            previousGroup.firstBaseline + previousGroup.maximumBaselineOffset * specification.unitsPerCssPixel -
            previousGroup.rowHeightNative) / specification.unitsPerCssPixel) + "px"
        : ((firstBaseline - maximumBaselineOffset * specification.unitsPerCssPixel) /
            specification.unitsPerCssPixel) + "px";
      row.style.setProperty("--row-size", (fontSizeFor(activeTracks[0]) || 16) + "px");

      const maxLineIndex = Math.max(...rowNumbers);
      for (let rowIndex = 0; rowIndex <= maxLineIndex; rowIndex += 1) {
        const placements = tracks.map(track => track.find(item => item.row === rowIndex) || null);
        const baselineValues = placements.filter(Boolean).map(item => item.baseline);
        if (!baselineValues.length) continue;
        const lineBaseline = Math.min(...baselineValues);
        const line = document.createElement("div");
        line.className = "verse-line";
        line.dataset.planRow = String(rowIndex);
        line.dataset.nativeBaseline = String(lineBaseline);
        line.style.position = "absolute";
        line.style.left = "0";
        line.style.top = ((lineBaseline - firstBaseline) / specification.unitsPerCssPixel) + "px";
        line.style.display = "block";
        line.style.width = "100%";
        line.style.height = "0";
        line.style.minHeight = "0";
        row.append(line);

        for (const track of activeTracks) {
          const placement = placements[track];
          const column = [
            { key: "hebrew", className: "hebrew", lang: "he", dir: "rtl" },
            { key: "transliteration", className: "transliteration", lang: "en-Latn", dir: "ltr" },
            { key: "english", className: "english", lang: "en", dir: "ltr" }
          ][track];
          const wrapper = document.createElement("div");
          wrapper.className = "verse-column " + column.className + "-column";
          wrapper.dataset.track = String(track);
          wrapper.style.position = "absolute";
          wrapper.style.left = placement ? (placement.x / specification.unitsPerCssPixel) + "px" : "0";
          wrapper.style.top = placement
            ? (((placement.baseline - lineBaseline) / specification.unitsPerCssPixel) +
                maximumBaselineOffset - baselineOffsetFor(track)) + "px"
            : (maximumBaselineOffset - baselineOffsetFor(track)) + "px";
          wrapper.style.width = "max-content";
          wrapper.style.minWidth = "0";
          const text = document.createElement("div");
          text.className = "verse-text " + column.className;
          text.lang = column.lang;
          text.dir = column.dir;
          text.style.position = "relative";
          text.style.left = "0";
          text.style.top = "0";
          text.style.width = "max-content";
          text.style.maxWidth = "none";
          text.style.fontSize = fontSizeFor(track) + "px";
          text.style.lineHeight = String(lineScale);
          text.style.whiteSpace = "pre";
          text.dataset.planReference = verse.reference;
          text.dataset.planTrack = String(track);
          text.dataset.planRow = String(rowIndex);
          if (placement) {
            text.dataset.planText = placement.text;
            text.dataset.layoutX = String(placement.x);
            text.dataset.layoutBaseline = String(placement.baseline);
            text.dataset.nativeScale = String(placement.scale);
            const pwaHebrewScale = track === 0 ? state.settings.hebrewCompression / 100 : 1;
            const nativeScaleWithPwaLimit = track === 0 && state.settings.hebrewCompressionEnabled
              ? Math.max(compressionMinimum(true, state.settings.hebrewCompressionLimit), placement.scale)
              : placement.scale;
            const appliedScale = nativeScaleWithPwaLimit * pwaHebrewScale;
            text.dataset.layoutScale = String(appliedScale);
            if (track === 0) text.dataset.pwaHebrewScale = String(appliedScale / Math.max(placement.scale, 0.000001));
            const marker = verseMarker(verse.reference, verseIndex, track);
            let bodyText = placement.text;
            if (placement.row === 0 && bodyText.startsWith(marker)) {
              const afterMarker = bodyText.slice(marker.length);
              if (afterMarker.startsWith("\u00a0") || afterMarker.startsWith(" ")) {
                const separator = afterMarker[0];
                bodyText = afterMarker.slice(1);
                appendVerseMarker(text, marker);
                text.append(document.createTextNode(separator));
              }
            }
            const source = specification.sources[verseIndex][track];
            const cursor = sourceCursors[verseIndex][track];
            const sourceRange = layoutSourceRangeForWords(source, cursor, bodyText);
            if (!sourceRange) {
              throw new ReaderError("The shared Reader layout text did not match the verified source for " +
                verse.reference + " on track " + track + ", row " + placement.row + ". The passage was withheld.", undefined, "layout");
            }
            if (bodyText) {
              const body = document.createElement("span");
              body.className = "line-body";
              body.dataset.sourceStart = String(sourceRange.start);
              body.dataset.sourceEnd = String(sourceRange.end);
              body.dataset.planText = bodyText;
              body.style.setProperty("--line-scale-x", String(appliedScale));
              appendMappedLayoutText(body, source, sourceRange.start, sourceRange.end);
              if (sourceRange.insertedHyphens) body.append(document.createTextNode("-".repeat(sourceRange.insertedHyphens)));
              text.append(body);
            }
            sourceCursors[verseIndex][track] = sourceRange.nextCursor;
          }
          wrapper.append(text);
          line.append(wrapper);
        }
      }
      renderedContent.append(row);
      previousGroup = { firstBaseline, lastBaseline, maximumBaselineOffset, rowHeightNative };
    }

    for (const group of acceptedGroups) {
      for (const track of activeTracks) {
        const source = specification.sources[group.verseIndex][track];
        const cursor = sourceCursors[group.verseIndex][track];
        if (source.words.length && (cursor.word !== source.words.length || cursor.offset !== 0)) {
          throw new ReaderError("The shared Reader layout engine omitted part of " + group.verse.reference +
            ". The passage was withheld.", undefined, "layout");
        }
      }
    }

    content.replaceChildren(renderedContent);
    content.style.minHeight = Math.max(0, plan.height / specification.unitsPerCssPixel) + "px";
    const readerStatus = el("readerStatus");
    if (readerStatus) {
      readerStatus.textContent = "";
      readerStatus.hidden = true;
    }
    if (notice) {
      if (unpairedReferences.length) {
        const examples = unpairedReferences.slice(0, 3).join(", ");
        const more = unpairedReferences.length > 3 ? ", and " + (unpairedReferences.length - 3) + " more" : "";
        warnings.push("One-to-one Hebrew/transliteration alignment is unavailable for " + unpairedReferences.length +
          " verse(s) (" + examples + more + "). Those verses are hidden to prevent mismatched line starts.");
        notice.dataset.unpairedAlignmentWarning = "true";
      } else {
        delete notice.dataset.unpairedAlignmentWarning;
      }
      if (unavailableFallbackReferences.length) {
        const uniqueReferences = [...new Set(unavailableFallbackReferences)];
        const examples = uniqueReferences.slice(0, 3).join(", ");
        const moreCount = uniqueReferences.length - 3;
        const more = moreCount > 0 ? ", and " + moreCount + " more" : "";
        warnings.push("The shared planner has no text in the selected column(s) for " + uniqueReferences.length +
          " verse(s) (" + examples + more + "). Those verses were withheld instead of substituting Hebrew into a different language column.");
        notice.dataset.nativeFallbackWarning = "true";
      } else {
        delete notice.dataset.nativeFallbackWarning;
      }
      if (englishCompressionFailure && !printLayout) {
        warnings.push("The full English text remains visible, but one or more rows need more compression than the selected limit allows. Increase maximum English compression or reduce English text size.");
        notice.dataset.englishCompressionWarning = "true";
      } else {
        delete notice.dataset.englishCompressionWarning;
      }
      if (transliterationCompressionExceeded) {
        warnings.push("A long transliteration word exceeded its selected compression limit so it could stay paired with the Hebrew row.");
        notice.dataset.transliterationCompressionWarning = "true";
      } else {
        delete notice.dataset.transliterationCompressionWarning;
      }
      if (warnings.length) {
        notice.textContent = warnings.join(" ");
        notice.hidden = false;
      } else {
        notice.textContent = "";
        notice.hidden = true;
      }
    }
    setReaderControls();
    rememberPassageViewportAnchor();
    return !englishCompressionFailure;
  } catch (error) {
    return showLayoutFailure(error);
  }
}
function setReaderControls() {
  const pressed = [["hebrewToggle", state.showHebrew], ["transliterationToggle", state.showTransliteration], ["englishToggle", state.showEnglish]];
  for (const [id, value] of pressed) el(id)?.setAttribute("aria-pressed", String(value));
  const previousDisabled = state.activeSectionIndex <= 0;
  for (const id of ["previousSection", "previousSectionBottom", "readerPreviousSection", "readerMenuPrevious"]) {
    const button = el(id);
    if (button) button.disabled = previousDisabled;
  }
  const total = state.activeWork?.metadata?.sections.length || 0;
  const nextDisabled = state.activeSectionIndex < 0 || state.activeSectionIndex >= total - 1;
  for (const id of ["nextSection", "nextSectionBottom", "readerNextSection", "readerMenuNext"]) {
    const button = el(id);
    if (button) button.disabled = nextDisabled;
  }
}

function saveLastLocation(title, section) {
  try { localStorage.setItem(LAST_LOCATION_KEY, JSON.stringify({ title, section })); }
  catch { showToast("The browser could not save your reading location."); }
}

function readLastLocation() {
  try {
    const value = JSON.parse(localStorage.getItem(LAST_LOCATION_KEY) || "null");
    if (value && typeof value.title === "string" && Number.isInteger(value.section) && value.section >= 0) return value;
  } catch { /* Ignore a damaged local location record. */ }
  return null;
}

function showContinueButton() {
  const saved = readLastLocation();
  const button = el("continueButton");
  if (!button) return;
  const hasSavedWork = Boolean(saved && state.byTitle.has(saved.title));
  button.hidden = !state.browserSessionActive;
  button.textContent = hasSavedWork ? "Continue reading" : "Last reading";
  button.onclick = async () => {
    if (hasSavedWork) {
      await openWork(saved.title);
      if (state.activeWork?.metadata) await openSection(Math.min(saved.section, Math.max(0, state.activeWork.metadata.sections.length - 1)));
      return;
    }
    const initial = state.byTitle.get("Genesis") || state.byTitle.values().next().value;
    if (!initial) return showToast("There are no available works in this library yet.");
    await openWork(initial.title);
    if (state.activeWork?.metadata?.sections.length) await openSection(0);
  };
}

function openSettings() {
  const active = document.activeElement;
  settingsOpener = active instanceof HTMLElement && active !== document.body ? active : null;
  const menuTitle = el("menuTitle");
  const reading = !el("readerView")?.hidden;
  if (reading) leaveReadingFullscreen();
  if (menuTitle) menuTitle.textContent = reading ? "Reading menu" : "Settings";
  el("readerMenuActions").hidden = !reading;
  el("readerMenuSettingsTitle").hidden = !reading;
  el("installButton").hidden = reading || !state.installPrompt;
  if (reading) {
    const work = state.activeWork?.pin;
    const hebrew = String(work?.heTitle || "");
    const english = String(work?.title || "");
    el("readerMenuBookHebrew").textContent = hebrew;
    el("readerMenuBookHebrew").hidden = !hebrew.trim() || hebrew === english;
    el("readerMenuBookEnglish").textContent = english;
    el("readerMenuSection").textContent = el("passageReference").textContent || "";
    populateReaderMenu();
  }
  el("serverOrigin").value = state.apiOrigin;
  el("settingsResult").textContent = "";
  el("settingsResult").removeAttribute("data-state");
  syncSessionControls();
  applyReaderSettings();
  const dialog = el("settingsDialog");
  const launcher = el("readerControlsLauncher");
  if (launcher) launcher.setAttribute("aria-expanded", "true");
  dialog.showModal();
}

function populateReaderMenu() {
  const bookSelect = el("readerMenuBook");
  bookSelect.replaceChildren();
  for (const work of state.byTitle.values()) {
    const option = document.createElement("option");
    option.value = work.title;
    option.textContent = work.title;
    bookSelect.append(option);
  }
  bookSelect.value = state.activeWork?.pin.title || "";
  const sections = state.activeWork?.metadata?.sections || [];
  const sectionNumber = el("readerMenuSectionNumber");
  sectionNumber.min = "1";
  sectionNumber.max = String(Math.max(1, sections.length));
  sectionNumber.value = String(Math.max(1, state.activeSectionIndex + 1));
  sectionNumber.disabled = sections.length === 0;
  el("readerMenuGo").disabled = sections.length === 0;
  el("readerMenuPrevious").disabled = state.activeSectionIndex <= 0;
  el("readerMenuNext").disabled = sections.length === 0 || state.activeSectionIndex >= sections.length - 1;
  el("readerMenuDetailsText").hidden = true;
  el("readerMenuDetails").setAttribute("aria-expanded", "false");
}

async function chooseReaderMenuBook() {
  const title = el("readerMenuBook").value;
  if (!title || title === state.activeWork?.pin.title) return;
  el("settingsDialog").close();
  await openWork(title);
  if (state.activeWork?.metadata?.sections.length) await openSection(0);
}

function openReaderMenuSection() {
  const total = state.activeWork?.metadata?.sections.length || 0;
  const index = Number(el("readerMenuSectionNumber").value) - 1;
  if (!Number.isInteger(index) || index < 0 || index >= total) {
    showToast(`Choose a section from 1 to ${total}.`);
    return;
  }
  el("settingsDialog").close();
  openSection(index);
}

function openReaderMenuReference() {
  const query = el("readerMenuReference").value.trim().toLocaleLowerCase();
  if (!query) {
    leaveReaderForSections();
    el("sectionSearch").focus({ preventScroll: true });
    return;
  }
  const sections = state.activeWork?.metadata?.sections || [];
  const index = sections.findIndex(section => {
    const reference = String(section.ref || "").trim().toLocaleLowerCase();
    return reference === query || query.startsWith(`${reference}:`);
  });
  if (index < 0) {
    showToast("That reference is not in this verified work.");
    return;
  }
  el("settingsDialog").close();
  openSection(index);
}

async function copyReaderTrack(key, label, plain = false) {
  let value = state.activeRows.map(row => plainText(String(row[key] || "")).trim()).filter(Boolean).join("\n");
  if (plain) value = value.normalize("NFD").replace(/\p{M}/gu, "");
  if (!value) {
    showToast(`Nothing to copy in ${label}.`);
    return;
  }
  try {
    if (navigator.clipboard?.writeText) await navigator.clipboard.writeText(value);
    else {
      const field = document.createElement("textarea");
      field.value = value;
      field.setAttribute("readonly", "");
      field.style.position = "fixed";
      field.style.opacity = "0";
      document.body.append(field);
      field.select();
      const copied = document.execCommand("copy");
      field.remove();
      if (!copied) throw new ReaderError("Clipboard access is unavailable.");
    }
    showToast(`Copied ${label}.`);
  } catch {
    showToast("The browser could not copy this passage.");
  }
}

function toggleReaderDetails() {
  const details = el("readerMenuDetailsText");
  if (!details.hidden) {
    details.hidden = true;
    el("readerMenuDetails").setAttribute("aria-expanded", "false");
    return;
  }
  const metadata = state.activeWork?.metadata;
  const section = metadata?.sections?.[state.activeSectionIndex];
  const editions = (section?.versions || []).map(pin => metadata?.versions?.[Number(pin.v)]?.edition).filter(Boolean);
  details.textContent = [
    state.activeWork?.pin.title || "Private Reader",
    section?.ref || "",
    `${state.activeRows.length} verses loaded`,
    editions.length ? `Pinned editions: ${editions.join(" · ")}` : ""
  ].filter(Boolean).join("\n");
  details.hidden = false;
  el("readerMenuDetails").setAttribute("aria-expanded", "true");
}

function leaveReaderForSections() {
  el("readerView").hidden = true;
  el("workView").hidden = false;
  el("settingsDialog").close();
  setReaderView("work");
  window.scrollTo({ top: 0, behavior: "instant" });
}

function leaveReaderForLibrary() {
  el("readerView").hidden = true;
  el("settingsDialog").close();
  showLibraryHome();
}

function resizeReaderText(delta) {
  state.readerSize = Math.max(.5, Math.min(4, Math.round((state.readerSize + delta / 16) * 16) / 16));
  localStorage.setItem(READER_SIZE_KEY, String(state.readerSize));
  syncTrackSizeControls();
  renderPassage();
}

async function printPassage() {
  if (el("readerView")?.hidden) return;
  if (typeof window.print !== "function") {
    showToast("Printing is not available in this browser.");
    return;
  }
  let entries;
  let notes;
  try {
    showToast("Verifying the selected sections for print…");
    entries = await resolvePrintSelectionEntries();
    if (!entries.length) {
      showToast("Open a section with verses before printing.");
      return;
    }
    notes = await loadPrintCommentary(entries);
    await waitForPrintFonts();
  } catch (error) {
    showToast(error instanceof ReaderError ? error.message : "The selected print range could not be verified.");
    return;
  }
  const printCheck = validatePrintLayout();
  if (printCheck.error) {
    showToast(printCheck.error);
    return;
  }
  const dialog = el("settingsDialog");
  if (hasPrintAlignmentError(entries.map(entry => entry.row))) {
    readerPrintHandoff = Boolean(dialog?.open);
    if (dialog?.open) dialog.close();
    updatePrintAlignmentWarning(true, entries.map(entry => entry.row));
    showToast("Printing stopped: Hebrew and transliteration are not paired one-to-one for every verse.");
    return;
  }
  readerPrintLayoutActive = true;
  if (!preparePrintDocument(entries, printCheck.geometry, printCheck.overrides, notes)) {
    const emptySelection = el("readerView")?.hasAttribute("data-print-columns-empty");
    readerPrintLayoutActive = false;
    el("readerView")?.removeAttribute("data-print-commentary-error");
    el("readerView")?.removeAttribute("data-print-columns-empty");
    el("readerView")?.removeAttribute("data-print-pages");
    preparedPrintSnapshot = null;
    clearPrintPageRule();
    const printDocument = el("printDocument");
    if (printDocument) {
      printDocument.replaceChildren();
      printDocument.hidden = true;
      delete printDocument.dataset.printMeasuring;
    }
    renderPassage();
    showToast(emptySelection
      ? "Printing stopped: the selected print columns contain no text in this selection."
      : "Printing stopped: a verse row or commentary footer cannot fit safely on the selected paper size.");
    return;
  }
  preparedPrintSnapshot = { entries, notes, workTitle: state.activeWork?.pin?.title || "" };
  updatePrintAlignmentWarning(false, entries.map(entry => entry.row));
  // Closing the reading menu normally re-enters immersive mode. Suppress that
  // request even if the browser queues its dialog close event.
  readerPrintHandoff = dialog.open;
  if (dialog.open) dialog.close();
  leaveReadingFullscreen();
  window.print();
}

async function waitForPrintFonts() {
  const fonts = document.fonts;
  if (!fonts?.ready) return;
  let timeoutId;
  try {
    await Promise.race([
      fonts.ready,
      new Promise((_, reject) => {
        timeoutId = window.setTimeout(() => {
          reject(new ReaderError("The reading fonts are still loading. Wait for the passage to finish loading, then print again."));
        }, 15_000);
      })
    ]);
  } finally {
    window.clearTimeout(timeoutId);
  }
}

function validatePrintLayout() {
  const geometry = printDimensions();
  if (geometry.contentWidth < 50 || geometry.contentHeight < 50) {
    return { error: "Choose paper dimensions that leave at least 50 mm for printed text." };
  }
  const parsed = parsePrintPageOverrides();
  if (parsed.error) return { error: parsed.error };
  return { geometry, overrides: parsed.overrides };
}

function printSelectionEntries() {
  const rows = state.activeRows;
  if (!rows.length) return [];
  const sectionIndex = state.activeSectionIndex;
  const sectionRef = state.activeWork?.metadata?.sections?.[sectionIndex]?.ref || "";
  if (state.printSettings.scope !== "range") return rows.map((row, index) => ({ row, index, sectionIndex, sectionRef }));
  const first = Math.min(Math.max(0, state.printSettings.rangeStart), rows.length - 1);
  const last = Math.min(Math.max(0, state.printSettings.rangeEnd), rows.length - 1);
  const start = Math.min(first, last);
  const end = Math.max(first, last);
  return rows.slice(start, end + 1).map((row, offset) => ({ row, index: start + offset, sectionIndex, sectionRef }));
}

async function resolvePrintSelectionEntries() {
  const scope = state.printSettings.scope;
  if (scope === "section" || scope === "range") return printSelectionEntries();
  const metadata = state.activeWork?.metadata;
  const sections = metadata?.sections;
  if (!Array.isArray(sections) || !sections.length) throw new ReaderError("Open a verified work before printing a section range.");
  let first = scope === "work" ? 0 : Math.min(Math.max(0, state.printSettings.sectionStart), sections.length - 1);
  let last = scope === "work" ? sections.length - 1 : Math.min(Math.max(0, state.printSettings.sectionEnd), sections.length - 1);
  if (first > last) [first, last] = [last, first];
  if (last - first + 1 > 500) throw new ReaderError("This print range contains more than 500 sections. Choose a smaller section range.");
  const entries = [];
  for (let batchStart = first; batchStart <= last; batchStart += 4) {
    const batchEnd = Math.min(last, batchStart + 3);
    const sectionsInBatch = await Promise.all(Array.from({ length: batchEnd - batchStart + 1 }, async (_, offset) => {
      const sectionIndex = batchStart + offset;
      const section = sections[sectionIndex];
      const rows = sectionIndex === state.activeSectionIndex
        ? state.activeRows
        : await fetchVerifiedSection(metadata, sectionIndex);
      if (!Array.isArray(rows) || !rows.length) throw new ReaderError(`Verified section ${section?.ref || sectionIndex + 1} contains no printable text.`);
      return { sectionIndex, sectionRef: String(section?.ref || ""), rows };
    }));
    for (const section of sectionsInBatch) {
      for (const [index, row] of section.rows.entries()) entries.push({ row, index, sectionIndex: section.sectionIndex, sectionRef: section.sectionRef });
      if (entries.length > 20_000) throw new ReaderError("This print range exceeds the 20,000-row safety limit. Choose a smaller range.");
    }
  }
  return entries;
}

async function loadPrintCommentary(entries) {
  const selected = new Set(state.commentary.selected);
  if (!selected.size) return [];
  const metadata = state.activeWork?.metadata;
  if (!metadata) throw new ReaderError("The active work metadata is unavailable for commentary verification.");
  const groups = new Map();
  for (const entry of entries) {
    let group = groups.get(entry.sectionIndex);
    if (!group) {
      group = { sectionRef: entry.sectionRef, references: new Set() };
      groups.set(entry.sectionIndex, group);
    }
    if (entry.row.reference) group.references.add(entry.row.reference);
  }
  const metadataByTitle = new Map();
  const sectionRows = new Map();
  const notes = [];
  const seen = new Set();
  let paragraphCount = 0;
  let byteCount = 0;
  for (const group of groups.values()) {
    if (!group.sectionRef || !group.references.size) continue;
    const ref = group.sectionRef.replaceAll(" ", "_");
    const bytes = await requestBytes(apiUrl(`/api/related/${encodeURIComponent(ref)}`), {
      accept: "application/json", limit: MAX_COMMENTARY_BYTES, timeout: 30_000
    });
    let response;
    try { response = JSON.parse(decode(bytes)); }
    catch { throw new ReaderError(`The commentary links for ${group.sectionRef} are not valid JSON.`); }
    if (!response || typeof response !== "object" || Array.isArray(response) || !Array.isArray(response.links)) {
      throw new ReaderError(`The Reader service returned invalid commentary links for ${group.sectionRef}.`);
    }
    const links = [];
    for (const link of response.links) {
      if (!link || typeof link !== "object" || link.type !== "commentary" ||
          !matchingCommentaryAnchorReferences(link.anchorRef, group.references).length ||
          !isSafeLinkedReference(link.sourceRef) || typeof link.index_title !== "string" ||
          link.index_title.length === 0 || link.index_title.length > 300) continue;
      if (!selected.has(link.index_title) || !(link.sourceRef.startsWith(`${link.index_title} `) || link.sourceRef.startsWith(`${link.index_title}, `))) continue;
      const pin = state.byTitle.get(link.index_title);
      if (!pin) continue;
      const key = `${link.anchorRef}\n${link.index_title}\n${link.sourceRef}`;
      if (seen.has(key)) continue;
      seen.add(key);
      links.push({ anchorRef: link.anchorRef, sourceRef: link.sourceRef, indexTitle: link.index_title, pin });
      if (links.length > MAX_COMMENTARY_LINKS) throw new ReaderError(`The selected commentary for ${group.sectionRef} exceeds the print footer limit.`);
    }
    for (const link of links) {
      let sourceMetadata = metadataByTitle.get(link.indexTitle);
      if (!sourceMetadata) {
        sourceMetadata = await loadMetadata(link.pin);
        if (sourceMetadata.title !== link.indexTitle) throw new ReaderError("Pinned commentary metadata has a different work title.");
        metadataByTitle.set(link.indexTitle, sourceMetadata);
      }
      const commentarySectionIndex = matchingCommentarySection(sourceMetadata, link.sourceRef);
      if (commentarySectionIndex < 0) throw new ReaderError("A selected commentary reference is not covered by its pinned metadata.");
      const sectionKey = `${link.indexTitle}\n${commentarySectionIndex}`;
      let rows = sectionRows.get(sectionKey);
      if (!rows) {
        rows = await fetchVerifiedSection(sourceMetadata, commentarySectionIndex);
        sectionRows.set(sectionKey, rows);
      }
      const matchingRows = matchingCommentarySourceRows(link.sourceRef, rows);
      if (!matchingRows.length) throw new ReaderError("Pinned commentary text does not contain a linked reference.");
      for (const row of matchingRows) {
        paragraphCount += 1;
        byteCount += new TextEncoder().encode(`${row.hebrew || ""}\n${row.english || ""}`).byteLength;
        if (paragraphCount > MAX_COMMENTARY_PARAGRAPHS || byteCount > MAX_COMMENTARY_BYTES) {
          throw new ReaderError("Selected commentary exceeds the print footer size limit.");
        }
      }
      notes.push({ anchorRef: link.anchorRef, sourceTitle: link.indexTitle, sourceRef: link.sourceRef, rows: matchingRows });
    }
  }
  return notes;
}

function setPrintPageRule(geometry) {
  let style = el("printPageRule");
  if (!style) {
    style = document.createElement("style");
    style.id = "printPageRule";
    document.head.append(style);
  }
  const left = geometry.left;
  const right = geometry.right;
  const otherLeft = right;
  const otherRight = left;
  style.textContent = `@page { size: ${geometry.width}mm ${geometry.height}mm; margin: ${geometry.top}mm ${right}mm ${geometry.bottom}mm ${left}mm; }\n` +
    `@page:right { margin-left: ${left}mm; margin-right: ${right}mm; }\n` +
    `@page:left { margin-left: ${otherLeft}mm; margin-right: ${otherRight}mm; }`;
  const documentRoot = el("printDocument");
  documentRoot?.style.setProperty("--print-page-width", `${geometry.contentWidth}mm`);
  documentRoot?.style.setProperty("--print-page-height", `${geometry.contentHeight}mm`);
}

function clearPrintPageRule() {
  el("printPageRule")?.remove();
  const documentRoot = el("printDocument");
  documentRoot?.style.removeProperty("--print-page-width");
  documentRoot?.style.removeProperty("--print-page-height");
}

function makePrintHeading(referenceText = "") {
  const heading = document.createElement("div");
  heading.className = "passage-heading print-passage-heading";
  const title = document.createElement("div");
  const work = document.createElement("p");
  work.className = "eyebrow";
  work.textContent = el("passageWork")?.textContent || "";
  const reference = document.createElement("h1");
  reference.textContent = referenceText || el("passageReference")?.textContent || "";
  title.append(work, reference);
  heading.append(title);
  return heading;
}

function renderPrintCommentaryFooter(footer, references, notes = state.commentary.notes, continued = false, sourceAttribution = false) {
  footer.replaceChildren();
  const pageReferences = new Set(references);
  const relevant = notes.filter(note => matchingCommentaryAnchorReferences(note.anchorRef, pageReferences).length);
  footer.hidden = !relevant.length && !sourceAttribution;
  if (relevant.length) {
    const heading = document.createElement("h2");
    heading.className = "print-commentary-footer-heading";
    heading.textContent = continued ? "Commentary (continued)" : "Commentary";
    footer.append(heading);
  }
  for (const note of relevant) {
    const article = document.createElement("section");
    article.className = "print-commentary-note";
    const title = document.createElement("h3");
    title.textContent = note.sourceTitle;
    const source = document.createElement("p");
    source.className = "print-commentary-reference";
    source.textContent = `${note.anchorRef} · ${note.sourceRef}`;
    article.append(title, source);
    for (const row of note.rows) {
      const paragraph = document.createElement("div");
      paragraph.className = "print-commentary-paragraph";
      if (row.hebrew) {
        const hebrew = document.createElement("p");
        hebrew.className = "print-commentary-hebrew";
        hebrew.lang = "he";
        hebrew.dir = "rtl";
        appendSafeSource(hebrew, row.hebrew);
        paragraph.append(hebrew);
      }
      if (row.english) {
        const english = document.createElement("p");
        english.className = "print-commentary-english";
        english.lang = "en";
        appendSafeSource(english, row.english);
        paragraph.append(english);
      }
      article.append(paragraph);
    }
    footer.append(article);
  }
  if (sourceAttribution) {
    const attribution = document.createElement("p");
    attribution.className = "print-transliteration-attribution";
    attribution.textContent = SHABBAT_COMPANION_ATTRIBUTION;
    const sourceLink = document.createElement("a");
    sourceLink.href = SHABBAT_COMPANION_SOURCE_URL;
    sourceLink.rel = "noreferrer";
    sourceLink.textContent = " Source and license details.";
    attribution.append(sourceLink);
    footer.append(attribution);
  }
}

function setPrintPageReferenceAnchors(page) {
  const references = [...new Set(page.references.filter(reference => typeof reference === "string" && reference.length > 0))];
  page.page.dataset.printReferenceAnchors = JSON.stringify(references);
}

function makePrintCommentaryPage(includeHeading, referenceText) {
  const page = document.createElement("article");
  page.className = "print-commentary-page";
  const body = document.createElement("div");
  body.className = "print-page-body";
  if (includeHeading) body.append(makePrintHeading(referenceText));
  const footer = document.createElement("footer");
  footer.className = "print-commentary-footer";
  footer.hidden = true;
  el("printDocument").append(page);
  page.append(body, footer);
  const printPage = { page, body, footer, references: [] };
  setPrintPageReferenceAnchors(printPage);
  return printPage;
}

function printPageFits(page) {
  const layout = page.page.getBoundingClientRect();
  if (layout.height < 100 || page.page.clientHeight < 100) return false;
  const bodyOverflow = page.body.scrollHeight > page.body.clientHeight + 2;
  const footerOverflow = !page.footer.hidden && page.footer.scrollHeight > page.footer.clientHeight + 2;
  return !bodyOverflow && !footerOverflow && page.page.scrollHeight <= page.page.clientHeight + 2;
}

function splitPrintCommentaryText(value, maximum = 160) {
  const source = String(value || "");
  if (!source) return [];
  const segmenter = typeof Intl.Segmenter === "function"
    ? new Intl.Segmenter(undefined, { granularity: "grapheme" })
    : null;
  const units = segmenter
    ? Array.from(segmenter.segment(source), part => part.segment)
    : Array.from(source);
  const chunks = [];
  let cursor = 0;
  while (cursor < units.length) {
    let end = Math.min(units.length, cursor + maximum);
    if (end < units.length) {
      let boundary = end - 1;
      while (boundary > cursor + Math.floor(maximum / 2) && !/^\s$/u.test(units[boundary])) boundary -= 1;
      if (boundary > cursor + Math.floor(maximum / 2)) end = boundary + 1;
    }
    chunks.push(units.slice(cursor, end).join(""));
    cursor = end;
  }
  return chunks;
}

function printCommentaryUnits(notes) {
  const units = [];
  for (const note of notes) {
    for (const row of note.rows || []) {
      for (const track of ["hebrew", "english"]) {
        for (const text of splitPrintCommentaryText(row?.[track])) {
          if (!text) continue;
          units.push({
            anchorRef: note.anchorRef,
            sourceTitle: note.sourceTitle,
            sourceRef: note.sourceRef,
            row: track === "hebrew" ? { hebrew: text } : { english: text }
          });
        }
      }
    }
  }
  return units;
}

function groupPrintCommentaryUnits(units) {
  const grouped = [];
  const bySource = new Map();
  for (const unit of units) {
    const key = JSON.stringify([unit.anchorRef, unit.sourceTitle, unit.sourceRef]);
    let note = bySource.get(key);
    if (!note) {
      note = {
        anchorRef: unit.anchorRef,
        sourceTitle: unit.sourceTitle,
        sourceRef: unit.sourceRef,
        rows: []
      };
      bySource.set(key, note);
      grouped.push(note);
    }
    note.rows.push(unit.row);
  }
  return grouped;
}

function appendPrintCommentaryUnits(firstPage, units, pageReference, pageNumber, sourceAttribution = false) {
  let page = firstPage;
  let isVersePage = true;
  let additionalPages = 0;
  let cursor = 0;
  let hasPrintedCommentary = false;
  const verseReferences = firstPage.references.slice();
  while (cursor < units.length) {
    let bestEnd = cursor;
    let bestReferences = isVersePage
      ? verseReferences
      : [];
    for (let end = cursor + 1; end <= units.length; end += 1) {
      const candidates = units.slice(cursor, end);
      const references = isVersePage
        ? verseReferences
        : [...new Set(candidates.map(unit => unit.anchorRef))];
      renderPrintCommentaryFooter(
        page.footer,
        references,
        groupPrintCommentaryUnits(candidates),
        hasPrintedCommentary,
        sourceAttribution && isVersePage
      );
      if (!printPageFits(page)) break;
      bestEnd = end;
      bestReferences = references;
    }
    if (bestEnd === cursor) {
      renderPrintCommentaryFooter(page.footer, isVersePage ? verseReferences : [], [], hasPrintedCommentary, sourceAttribution && isVersePage);
      if (!isVersePage || !printPageFits(page) || pageNumber + additionalPages >= 200) return null;
      page = makePrintCommentaryPage(false, pageReference);
      isVersePage = false;
      additionalPages += 1;
      continue;
    }
    const selected = units.slice(cursor, bestEnd);
    page.references = bestReferences;
    setPrintPageReferenceAnchors(page);
    renderPrintCommentaryFooter(
      page.footer,
      bestReferences,
      groupPrintCommentaryUnits(selected),
      hasPrintedCommentary,
      sourceAttribution && isVersePage
    );
    hasPrintedCommentary = true;
    cursor = bestEnd;
    if (cursor < units.length) {
      if (pageNumber + additionalPages >= 200) return null;
      page = makePrintCommentaryPage(false, pageReference);
      isVersePage = false;
      additionalPages += 1;
    }
  }
  return additionalPages;
}

function buildPrintPages(entries, geometry, overrides, notes = state.commentary.notes) {
  const documentRoot = el("printDocument");
  if (!documentRoot || !entries.length) return false;
  const readerView = el("readerView");
  readerView?.removeAttribute("data-print-columns-empty");
  const selectedColumns = [
    { bit: 1, key: "hebrew" },
    { bit: 2, key: "transliteration" },
    { bit: 4, key: "english" }
  ].filter(column => state.printSettings.columnMask & column.bit);
  const hasSelectedText = entries.some(entry => selectedColumns.some(column =>
    plainText(String(entry.row[column.key] || "")).trim()));
  if (!hasSelectedText) {
    readerView?.setAttribute("data-print-columns-empty", "true");
    return false;
  }
  documentRoot.replaceChildren();
  documentRoot.hidden = false;
  documentRoot.dataset.printMeasuring = "true";
  const fontFamilies = printFontFamilies();
  documentRoot.style.setProperty("--font-hebrew", fontFamilies.hebrew);
  documentRoot.style.setProperty("--font-transliteration", fontFamilies.transliteration);
  documentRoot.style.setProperty("--font-english", fontFamilies.english);
  const printLayout = {
    columnMask: state.printSettings.columnMask,
    trackSizesPt: state.printSettings.trackSizesPt,
    baseSizePt: state.printSettings.textSizePt,
    contentHeightPt: geometry.contentHeight / 25.4 * 72,
    fontFamily: state.printSettings.fontFamily,
    fontFamilies
  };
  setPrintPageRule(geometry);
  const contentWidthPx = geometry.contentWidth / 25.4 * 96;
  const companionReferences = new Set(entries
    .filter(entry => entry.row.alignmentSource === "verified-vocalized-companion")
    .map(entry => entry.row.reference));
  const pageReference = entries.length === 1
    ? entries[0].row.reference
    : `${entries[0].row.reference} – ${entries.at(-1).row.reference}`;
  let cursor = 0;
  let pageNumber = 1;
  while (cursor < entries.length) {
    if (pageNumber > 200) {
      documentRoot.replaceChildren();
      documentRoot.hidden = true;
      delete documentRoot.dataset.printMeasuring;
      return false;
    }
    const textSizePt = overrides.get(pageNumber) || state.printSettings.textSizePt;
    if (!renderPassage(true, contentWidthPx, textSizePt * 96 / 72, entries.map(entry => entry.row), printLayout)) {
      documentRoot.replaceChildren();
      documentRoot.hidden = true;
      delete documentRoot.dataset.printMeasuring;
      return false;
    }
    const renderedRows = [...el("passageContent").querySelectorAll(".verse-row")];
    let page = makePrintCommentaryPage(pageNumber === 1, pageReference);
    const pageUsesCompanion = () => page.references.some(reference => companionReferences.has(reference));
    let next = cursor;
    let continuationPages = 0;
    while (next < entries.length) {
      const entry = entries[next];
      const sourceRow = renderedRows[next];
      if (!sourceRow) {
        documentRoot.replaceChildren();
        documentRoot.hidden = true;
        delete documentRoot.dataset.printMeasuring;
        return false;
      }
      const cloned = sourceRow.cloneNode(true);
      page.body.append(cloned);
      page.references.push(entry.row.reference || "");
      setPrintPageReferenceAnchors(page);
      renderPrintCommentaryFooter(page.footer, page.references, notes, false, pageUsesCompanion());
      if (printPageFits(page)) {
        next += 1;
        continue;
      }
      const firstRowOnPage = next === cursor;
      if (!firstRowOnPage) {
        cloned.remove();
        page.references.pop();
        setPrintPageReferenceAnchors(page);
        renderPrintCommentaryFooter(page.footer, page.references, notes, false, pageUsesCompanion());
        if (printPageFits(page)) break;
      }
      const pageReferences = new Set(page.references);
      const relevantNotes = notes.filter(note => matchingCommentaryAnchorReferences(note.anchorRef, pageReferences).length);
      const units = printCommentaryUnits(relevantNotes);
      if (!units.length) {
        documentRoot.replaceChildren();
        documentRoot.hidden = true;
        delete documentRoot.dataset.printMeasuring;
        return false;
      }
      renderPrintCommentaryFooter(page.footer, page.references, [], false, pageUsesCompanion());
      if (!printPageFits(page)) {
        documentRoot.replaceChildren();
        documentRoot.hidden = true;
        delete documentRoot.dataset.printMeasuring;
        return false;
      }
      const addedPages = appendPrintCommentaryUnits(page, units, pageReference, pageNumber, pageUsesCompanion());
      if (addedPages === null) {
        documentRoot.replaceChildren();
        documentRoot.hidden = true;
        delete documentRoot.dataset.printMeasuring;
        return false;
      }
      continuationPages += addedPages;
      if (firstRowOnPage) next += 1;
      break;
    }
    if (next <= cursor) {
      documentRoot.replaceChildren();
      documentRoot.hidden = true;
      delete documentRoot.dataset.printMeasuring;
      return false;
    }
    cursor = next;
    pageNumber += 1 + continuationPages;
  }
  if ([...overrides.keys()].some(page => page >= pageNumber)) {
    documentRoot.replaceChildren();
    documentRoot.hidden = true;
    delete documentRoot.dataset.printMeasuring;
    return false;
  }
  delete documentRoot.dataset.printMeasuring;
  return true;
}

function updatePrintCommentaryWarning(message = "") {
  const warning = el("printCommentaryWarning");
  if (!warning) return;
  warning.textContent = message;
  warning.hidden = !message;
  el("readerView")?.toggleAttribute("data-print-commentary-error", Boolean(message) && readerPrintLayoutActive);
}

function preparePrintDocument(entries = printSelectionEntries(), geometry = printDimensions(), overrides = new Map(), notes = state.commentary.notes) {
  if (!buildPrintPages(entries, geometry, overrides, notes)) {
    const detail = notes.length ? "A verse row or selected commentary exceeds the printable page area." : "A verse row exceeds the printable page area.";
    updatePrintCommentaryWarning(`Printing stopped. ${detail} No passage text is included in this printout.`);
    el("readerView")?.removeAttribute("data-print-pages");
    return false;
  }
  updatePrintCommentaryWarning("");
  el("readerView")?.removeAttribute("data-print-commentary-error");
  el("readerView")?.setAttribute("data-print-pages", "true");
  return true;
}

function hasPrintAlignmentError(rows = state.activeRows) {
  const bothRequested = (state.printSettings.columnMask & 3) === 3;
  return bothRequested && rows.some(row => {
    if (!String(row.hebrew || "").trim()) return false;
    return !hasValidWordPair(sourceWordParts(row.hebrew), row.transliterationWords || []);
  });
}

function updatePrintAlignmentWarning(screenVisible = false, rows = state.activeRows) {
  let warning = el("printAlignmentWarning");
  if (!warning) {
    warning = document.createElement("p");
    warning.id = "printAlignmentWarning";
    warning.className = "print-alignment-warning";
    warning.setAttribute("role", "status");
    el("passageContent").before(warning);
  }
  const alignmentError = hasPrintAlignmentError(rows);
  warning.hidden = !alignmentError;
  warning.textContent = alignmentError
    ? "Printing stopped. At least one verse does not have a complete one-to-one Hebrew and transliteration word map. No passage text is included in this printout."
    : "";
  if (screenVisible && alignmentError) warning.dataset.screenVisible = "true";
  else delete warning.dataset.screenVisible;
  el("readerView")?.toggleAttribute("data-print-alignment-error", alignmentError && readerPrintLayoutActive);
}

async function checkConnection() {
  const result = el("settingsResult");
  result.dataset.state = "checking";
  result.textContent = "Checking pinned library and API…";
  try {
    const origin = validateOrigin(el("serverOrigin").value);
    const previous = state.apiOrigin;
    state.apiOrigin = origin;
    try {
      if (!state.pins) await loadPins();
      await fetchCatalog();
    } catch (error) {
      state.apiOrigin = previous;
      throw error;
    }
    result.dataset.state = "connected";
    result.textContent = "Your Reader service and verified catalog are ready.";
    setConnected();
  } catch (error) {
    result.dataset.state = "error";
    result.textContent = error instanceof ReaderError ? error.message : "The connection check failed.";
  }
}

function saveOrigin() {
  try {
    const origin = validateOrigin(el("serverOrigin").value);
    state.apiOrigin = origin;
    localStorage.setItem(API_ORIGIN_KEY, origin);
    el("settingsResult").dataset.state = "connected";
    el("settingsResult").textContent = "Server address saved. Checking the verified catalog…";
    bootstrap().then(() => {
      if (state.catalogReady) el("settingsResult").textContent = "Server address saved and catalog verified.";
      else el("settingsResult").dataset.state = "error";
    });
  } catch (error) {
    el("settingsResult").dataset.state = "error";
    el("settingsResult").textContent = error instanceof ReaderError ? error.message : "The server address is invalid.";
  }
}

function showToast(message) {
  const toast = el("toast");
  toast.textContent = message;
  toast.hidden = false;
  clearTimeout(state.toastTimer);
  state.toastTimer = setTimeout(() => { toast.hidden = true; }, 3300);
}

function bindEvents() {
  el("inviteForm").addEventListener("submit", event => {
    event.preventDefault();
    void redeemInvitation(el("invitationCode").value);
  });
  el("librarySearch").addEventListener("input", renderLibrary);
  el("openLibraryButton").addEventListener("click", showLibraryHome);
  el("settingsOpen").addEventListener("click", openSettings);
  el("readerSettingsOpen").addEventListener("click", openSettings);
  const readerControlsLauncher = el("readerControlsLauncher");
  if (readerControlsLauncher) {
    readerControlsLauncher.setAttribute("aria-haspopup", "dialog");
    readerControlsLauncher.setAttribute("aria-controls", "settingsDialog");
    readerControlsLauncher.setAttribute("aria-expanded", "false");
    readerControlsLauncher.addEventListener("click", openSettings);
  }
  el("appTheme").addEventListener("change", () => {
    state.settings.theme = el("appTheme").value;
    persistReaderSettings();
  });
  el("appearanceEnabled").addEventListener("change", () => {
    const appearance = state.settings.appearance;
    appearance.enabled = el("appearanceEnabled").checked;
    if (appearance.enabled && !validAppearanceTimes(appearance)) {
      appearance.enabled = false;
      el("appearanceEnabled").checked = false;
      showToast("Choose different start times for enabled profiles.");
    }
    persistReaderSettings();
  });
  el("appearanceBedtime").addEventListener("change", () => {
    const appearance = state.settings.appearance;
    const wasEnabled = appearance.bedtime;
    appearance.bedtime = el("appearanceBedtime").checked;
    if (appearance.bedtime && appearance.enabled && !validAppearanceTimes(appearance)) {
      appearance.bedtime = wasEnabled;
      el("appearanceBedtime").checked = wasEnabled;
      showToast("Choose different start times for enabled profiles.");
    }
    persistReaderSettings();
  });
  el("appearanceProfile").addEventListener("change", () => {
    state.settings.appearance.selected = Math.round(clamp(Number(el("appearanceProfile").value), 0, 2));
    persistReaderSettings();
  });
  el("appearanceStart").addEventListener("change", () => {
    const next = parseAppearanceTime(el("appearanceStart").value);
    const profile = state.settings.appearance.profiles[state.settings.appearance.selected];
    const previous = profile.start;
    if (next === null) {
      syncAppearanceControls();
      return;
    }
    profile.start = next;
    if (!validAppearanceTimes()) {
      profile.start = previous;
      showToast("Choose different start times for enabled profiles.");
    }
    persistReaderSettings();
  });
  for (const [id, background] of [["appearanceBackground", true], ["appearanceText", false]]) {
    el(id).addEventListener("change", () => {
      if (!el(id).checked) return;
      state.settings.appearance.profiles[state.settings.appearance.selected].background = background;
      persistReaderSettings();
    });
  }
  el("appearanceHue").addEventListener("input", () => {
    state.settings.appearance.profiles[state.settings.appearance.selected].hue = Number(el("appearanceHue").value);
    persistReaderSettings();
  });
  el("appearanceWhiteness").addEventListener("input", () => {
    state.settings.appearance.profiles[state.settings.appearance.selected].whiteness = Number(el("appearanceWhiteness").value) / 100;
    persistReaderSettings();
  });
  el("appearanceTemperature").addEventListener("input", () => {
    const progress = Number(el("appearanceTemperature").value) / 10000;
    state.settings.appearance.profiles[state.settings.appearance.selected].position = positionAtTemperature(menuKelvinAt(progress));
    persistReaderSettings();
  });
  el("appearanceTemperatureNumber").addEventListener("change", () => {
    const value = el("appearanceTemperatureNumber").value.trim();
    if (/^\d+$/.test(value)) {
      state.settings.appearance.profiles[state.settings.appearance.selected].position = positionAtTemperature(Number(value));
      persistReaderSettings();
    } else {
      syncAppearanceControls();
    }
  });
  el("appearanceTemperatureNumber").addEventListener("blur", () => syncAppearanceControls());
  el("appearanceTemperatureLower").addEventListener("click", () => {
    const profile = state.settings.appearance.profiles[state.settings.appearance.selected];
    profileTemperatureStep(profile, -1);
    persistReaderSettings();
  });
  el("appearanceTemperatureHigher").addEventListener("click", () => {
    const profile = state.settings.appearance.profiles[state.settings.appearance.selected];
    profileTemperatureStep(profile, 1);
    persistReaderSettings();
  });
  el("appearancePresetList").addEventListener("change", () => {
    state.appearancePresetSelection = el("appearancePresetList").value;
    el("appearancePresetName").value = state.appearancePresetSelection;
    syncAppearanceControls();
  });
  el("appearanceSavePreset").addEventListener("click", () => saveAppearancePreset(el("appearancePresetName").value));
  el("appearanceApplyPreset").addEventListener("click", () => applyAppearancePreset(state.appearancePresetSelection));
  el("appearanceReplacePreset").addEventListener("click", () => {
    if (state.appearancePresetSelection) saveAppearancePreset(state.appearancePresetSelection, true);
  });
  el("appearanceDeletePreset").addEventListener("click", () => deleteAppearancePreset(state.appearancePresetSelection));
  el("readingLayout").addEventListener("change", () => {
    state.settings.layout = el("readingLayout").value;
    persistReaderSettings();
  });
  el("keepScreenOn").addEventListener("change", () => {
    state.settings.keepScreenOn = el("keepScreenOn").checked;
    persistReaderSettings();
    void syncScreenWakeLock();
  });
  el("flickFriction").addEventListener("input", () => {
    state.settings.flickFriction = Math.round(clamp(Number(el("flickFriction").value), .5, 2) * 100) / 100;
    persistReaderSettings();
  });
  el("hebrewFont").addEventListener("change", () => {
    state.settings.hebrewFont = el("hebrewFont").value;
    persistReaderSettings();
  });
  el("englishFont").addEventListener("change", () => {
    state.settings.englishFont = el("englishFont").value;
    persistReaderSettings();
  });
  el("transliterationFont").addEventListener("change", () => {
    state.settings.transliterationFont = el("transliterationFont").value;
    if (state.settings.transliterationFont === "regular") state.settings.transliterationCantillation = false;
    persistReaderSettings();
  });
  for (const [id, bit] of [["showHebrew", 1], ["showTransliteration", 2], ["showEnglish", 4]]) {
    el(id).addEventListener("change", () => {
      const next = el(id).checked ? state.settings.columnMask | bit : state.settings.columnMask & ~bit;
      if (!next) {
        el(id).checked = true;
        showToast("At least one reading column must stay visible.");
        return;
      }
      state.settings.columnMask = next;
      persistReaderSettings();
    });
  }
  el("lineSpacing").addEventListener("input", () => {
    state.settings.lineSpacing = Number(el("lineSpacing").value);
    persistReaderSettings();
  });
  el("menuSize").addEventListener("input", () => {
    const value = clamp(Number(el("menuSize").value), 85, 125);
    state.settings.menuSize = 85 + 5 * Math.round((value - 85) / 5);
    persistReaderSettings();
  });
  el("columnSpacing").addEventListener("input", () => {
    state.settings.columnSpacing = Number(el("columnSpacing").value);
    persistReaderSettings();
  });
  for (const [id, track] of [["hebrewTextSize", 0], ["transliterationTextSize", 1], ["englishTextSize", 2]]) {
    el(id).addEventListener("input", () => {
      const base = Math.max(0.01, trackTextSizeBasePixels());
      state.settings.trackScales[track] = clamp(Number(el(id).value) / base, .125, 8);
      persistReaderSettings();
    });
  }
  for (const name of ["hebrew", "english", "transliteration"]) {
    el(`${name}CompressionEnabled`).addEventListener("change", () => {
      state.settings[`${name}CompressionEnabled`] = el(`${name}CompressionEnabled`).checked;
      persistReaderSettings();
    });
    el(`${name}CompressionLimit`).addEventListener("input", () => {
      state.settings[`${name}CompressionLimit`] = Math.round(clamp(Number(el(`${name}CompressionLimit`).value), 0, 65));
      persistReaderSettings();
    });
  }
  el("englishHyphenation").addEventListener("change", () => {
    state.settings.englishHyphenation = el("englishHyphenation").checked;
    persistReaderSettings();
  });
  el("transliterationCantillation").addEventListener("change", () => {
    if (el("transliterationCantillation").checked && state.settings.transliterationFont === "regular") {
      state.settings.transliterationFont = "trope-sans";
    }
    state.settings.transliterationCantillation = el("transliterationCantillation").checked;
    persistReaderSettings();
  });
  el("hebrewCompression").addEventListener("input", () => {
    state.settings.hebrewCompression = Number(el("hebrewCompression").value);
    el("hebrewCompression").setAttribute("aria-valuetext", `${state.settings.hebrewCompression}%`);
    persistReaderSettings();
  });
  el("temperatureKelvin").addEventListener("input", () => {
    setTemperature(temperatureAtProgress(Number(el("temperatureKelvin").value)));
  });
  el("temperatureNumber").addEventListener("input", () => {
    const value = el("temperatureNumber").value.trim();
    if (/^\d+$/.test(value)) setTemperature(Number(value));
  });
  el("temperatureNumber").addEventListener("change", () => {
    const value = el("temperatureNumber").value.trim();
    setTemperature(/^\d+$/.test(value) ? Number(value) : state.settings.temperature);
  });
  el("temperatureNumber").addEventListener("blur", () => {
    el("temperatureNumber").value = String(state.settings.temperature);
  });
  el("temperatureLower").addEventListener("click", () => setTemperature(stepTemperature(state.settings.temperature, -1)));
  el("temperatureHigher").addEventListener("click", () => setTemperature(stepTemperature(state.settings.temperature, 1)));
  el("signOutButton").addEventListener("click", () => { void signOutBrowser(); });
  el("retryConnectionButton").addEventListener("click", () => { void bootstrap(); });
  el("checkServerButton").addEventListener("click", checkConnection);
  el("saveServerButton").addEventListener("click", saveOrigin);
  el("libraryBack").addEventListener("click", () => {
    if (!state.catalogTrail.length) return;
    state.catalogTrail.pop();
    setReaderView("library");
    renderLibrary();
  });
  el("workBack").addEventListener("click", showLibraryHome);
  el("readerBack").addEventListener("click", () => {
    hideReaderControls();
    el("readerView").hidden = true;
    el("workView").hidden = false;
    setReaderView("work");
  });
  el("readerMenuLibrary").addEventListener("click", leaveReaderForLibrary);
  el("readerMenuSections").addEventListener("click", openReaderMenuReference);
  el("readerMenuBook").addEventListener("change", () => { void chooseReaderMenuBook(); });
  el("readerMenuGo").addEventListener("click", openReaderMenuSection);
  el("readerMenuSectionNumber").addEventListener("keydown", event => {
    if (event.key === "Enter") { event.preventDefault(); openReaderMenuSection(); }
  });
  el("readerMenuReference").addEventListener("keydown", event => {
    if (event.key === "Enter") { event.preventDefault(); openReaderMenuReference(); }
  });
  el("readerMenuSmallerText").addEventListener("click", () => resizeReaderText(-1));
  el("readerMenuLargerText").addEventListener("click", () => resizeReaderText(1));
  el("readerMenuCopyHebrew").addEventListener("click", () => { void copyReaderTrack("hebrew", "Hebrew"); });
  el("readerMenuCopyEnglish").addEventListener("click", () => { void copyReaderTrack("english", "English"); });
  el("readerMenuCopyLatin").addEventListener("click", () => { void copyReaderTrack("transliteration", "transliteration"); });
  el("readerMenuCopyPlainLatin").addEventListener("click", () => { void copyReaderTrack("transliteration", "plain transliteration", true); });
  el("readerMenuDetails").addEventListener("click", toggleReaderDetails);
  el("readerMenuPrint").addEventListener("click", printPassage);
  el("readerMenuPrintSettings").addEventListener("click", () => {
    const panel = el("readerMenuPrintPanel");
    if (!panel) return;
    panel.hidden = !panel.hidden;
    el("readerMenuPrintSettings").setAttribute("aria-expanded", String(!panel.hidden));
    if (!panel.hidden) syncPrintControls();
  });
  el("readFirstButton").addEventListener("click", () => openSection(0));
  const previous = () => openSection(state.activeSectionIndex - 1);
  const next = () => openSection(state.activeSectionIndex + 1);
  el("readerMenuPrevious").addEventListener("click", () => {
    el("settingsDialog").close();
    previous();
  });
  el("readerMenuNext").addEventListener("click", () => {
    el("settingsDialog").close();
    next();
  });
  el("previousSection").addEventListener("click", previous);
  el("nextSection").addEventListener("click", next);
  for (const id of ["previousSectionBottom", "readerPreviousSection"]) el(id)?.addEventListener("click", previous);
  for (const id of ["nextSectionBottom", "readerNextSection"]) el(id)?.addEventListener("click", next);
  el("printButton").addEventListener("click", printPassage);
  el("readerMenuCommentary").addEventListener("click", () => {
    const panel = el("readerMenuCommentaryPanel");
    if (!panel) return;
    panel.hidden = !panel.hidden;
    el("readerMenuCommentary").setAttribute("aria-expanded", String(!panel.hidden));
    if (!panel.hidden && state.commentary.status === "idle") void startCommentaryDiscovery();
  });
  el("readerMenuCommentaryRetry").addEventListener("click", () => { void startCommentaryDiscovery(true); });
  el("printScope").addEventListener("change", () => {
    const nextScope = el("printScope").value;
    if (nextScope === "section-range" && state.printSettings.scope !== "section-range") {
      state.printSettings.sectionStart = Math.max(0, state.activeSectionIndex);
      state.printSettings.sectionEnd = Math.max(0, state.activeSectionIndex);
    }
    state.printSettings.scope = ["range", "section-range", "work"].includes(nextScope) ? nextScope : "section";
    persistPrintSettings();
  });
  el("printRangeStart").addEventListener("change", () => {
    state.printSettings.rangeStart = Math.max(0, Number(el("printRangeStart").value) || 0);
    if (state.printSettings.rangeStart > state.printSettings.rangeEnd) state.printSettings.rangeEnd = state.printSettings.rangeStart;
    persistPrintSettings();
  });
  el("printRangeEnd").addEventListener("change", () => {
    state.printSettings.rangeEnd = Math.max(0, Number(el("printRangeEnd").value) || 0);
    if (state.printSettings.rangeEnd < state.printSettings.rangeStart) state.printSettings.rangeStart = state.printSettings.rangeEnd;
    persistPrintSettings();
  });
  el("printSectionStart").addEventListener("change", () => {
    state.printSettings.sectionStart = Math.max(0, Number(el("printSectionStart").value) || 0);
    if (state.printSettings.sectionStart > state.printSettings.sectionEnd) state.printSettings.sectionEnd = state.printSettings.sectionStart;
    persistPrintSettings();
  });
  el("printSectionEnd").addEventListener("change", () => {
    state.printSettings.sectionEnd = Math.max(0, Number(el("printSectionEnd").value) || 0);
    if (state.printSettings.sectionEnd < state.printSettings.sectionStart) state.printSettings.sectionStart = state.printSettings.sectionEnd;
    persistPrintSettings();
  });
  el("printPaper").addEventListener("change", () => {
    state.printSettings.paper = el("printPaper").value;
    persistPrintSettings();
  });
  el("printOrientation").addEventListener("change", () => {
    state.printSettings.orientation = el("printOrientation").value;
    persistPrintSettings();
  });
  for (const [id, key] of [["printPaperWidth", "customWidth"], ["printPaperHeight", "customHeight"], ["printTextSize", "textSizePt"]]) {
    el(id).addEventListener("change", () => {
      const value = Number(el(id).value);
      const minimum = key === "textSizePt" ? 8 : 100;
      const maximum = key === "textSizePt" ? 48 : 500;
      if (!Number.isFinite(value) || value < minimum || value > maximum) {
        showToast(key === "textSizePt" ? "Print text size must be 8–48 pt." : "Custom paper sides must be 100–500 mm.");
        syncPrintControls();
        return;
      }
      if (key === "textSizePt") {
        setPrintTextSize(value);
        return;
      }
      state.printSettings[key] = value;
      persistPrintSettings();
    });
  }
  el("printTextSizeSmaller").addEventListener("click", reduceAllPrintText);
  for (const side of ["top", "bottom", "inside", "outside"]) {
    const id = `printMargin${side[0].toUpperCase()}${side.slice(1)}`;
    el(id).addEventListener("change", () => {
      const value = Number(el(id).value);
      if (!Number.isFinite(value) || value < 0 || value > 254) {
        showToast("Print margins must be 0–254 mm.");
        syncPrintControls();
        return;
      }
      state.printSettings.margins[side] = value;
      persistPrintSettings();
    });
  }
  el("printBinding").addEventListener("change", () => {
    state.printSettings.binding = el("printBinding").value === "right" ? "right" : "left";
    persistPrintSettings();
  });
  el("printGutter").addEventListener("change", () => {
    const value = Number(el("printGutter").value);
    if (!Number.isFinite(value) || value < 0 || value > 254) {
      showToast("Spine gutter must be 0–254 mm.");
      syncPrintControls();
      return;
    }
    state.printSettings.gutterMm = value;
    persistPrintSettings();
  });
  for (const [id, bit] of [["printHebrewColumn", 1], ["printTransliterationColumn", 2], ["printEnglishColumn", 4]]) {
    el(id).addEventListener("change", () => {
      const nextMask = [["printHebrewColumn", 1], ["printTransliterationColumn", 2], ["printEnglishColumn", 4]]
        .reduce((mask, [controlId, columnBit]) => mask | (el(controlId).checked ? columnBit : 0), 0);
      if (!nextMask) {
        showToast("Keep at least one print column visible.");
        syncPrintControls();
        return;
      }
      state.printSettings.columnMask = nextMask;
      persistPrintSettings();
    });
  }
  el("printFontFamily").addEventListener("change", () => {
    state.printSettings.fontFamily = el("printFontFamily").value === "serif" ? "serif" : "sans";
    persistPrintSettings();
  });
  for (const [id, track] of [["printHebrewSize", 0], ["printTransliterationSize", 1], ["printEnglishSize", 2]]) {
    el(id).addEventListener("change", () => {
      const value = Number(el(id).value);
      if (!Number.isFinite(value) || value < 8 || value > 48) {
        showToast("Print track text sizes must be 8–48 pt.");
        syncPrintControls();
        return;
      }
      state.printSettings.trackSizesPt[track] = Math.round(value * 10) / 10;
      persistPrintSettings();
    });
  }
  el("printPageSizeOverrides").addEventListener("change", () => {
    state.printSettings.pageSizeOverrides = el("printPageSizeOverrides").value.slice(0, 512);
    persistPrintSettings();
  });
  el("printPresetList").addEventListener("change", () => {
    state.printPresetSelection = el("printPresetList").value;
    el("printPresetName").value = state.printPresetSelection;
    syncPrintControls();
  });
  el("printPresetName").addEventListener("input", () => {
    const name = el("printPresetName").value.trim();
    const existing = Object.keys(state.printPresets).find(saved => saved.toLocaleLowerCase() === name.toLocaleLowerCase());
    state.printPresetSelection = existing || "";
    syncPrintControls();
    el("printPresetName").value = name;
  });
  el("printPresetSave").addEventListener("click", () => savePrintPreset(el("printPresetName").value));
  el("printPresetApply").addEventListener("click", applyPrintPreset);
  el("printPresetDelete").addEventListener("click", deletePrintPreset);
  const passageContent = el("passageContent");
  document.addEventListener("pointerdown", beginReaderTap, true);
  document.addEventListener("pointermove", moveReaderTap, true);
  document.addEventListener("pointerup", endReaderTap, true);
  document.addEventListener("pointercancel", leaveReaderTap, true);
  document.addEventListener("touchstart", beginReaderTouch, { passive: true });
  document.addEventListener("touchmove", moveReaderTouch, { passive: false });
  document.addEventListener("touchend", finishReaderTouch, { passive: true });
  document.addEventListener("touchcancel", cancelReaderTouch, { passive: true });
  document.addEventListener("visibilitychange", () => { void syncScreenWakeLock(); });
  passageContent.addEventListener("keydown", event => {
    if (event.key === "Enter") {
      event.preventDefault();
      readerTapCount = 0;
      openSettings();
    }
  });
  window.addEventListener("scroll", showReaderControls, { passive: true });
  window.addEventListener("resize", reflowPassageForViewport, { passive: true });
  const readerToolbar = el("readerToolbar");
  readerToolbar?.addEventListener("focusin", () => {
    document.body.dataset.readerControls = "visible";
    clearTimeout(readerControlsTimer);
  });
  readerToolbar?.addEventListener("focusout", () => {
    setTimeout(() => { if (!readerToolbar.contains(document.activeElement)) hideReaderControls(); }, 0);
  });
  const settingsDialog = el("settingsDialog");
  settingsDialog.addEventListener("click", event => {
    if (event.target !== settingsDialog) return;
    const bounds = settingsDialog.getBoundingClientRect();
    if (event.clientX < bounds.left || event.clientX > bounds.right || event.clientY < bounds.top || event.clientY > bounds.bottom) settingsDialog.close();
  });
  settingsDialog.addEventListener("close", () => {
    if (readerControlsLauncher) readerControlsLauncher.setAttribute("aria-expanded", "false");
    hideReaderControls();
    const returnTarget = settingsOpener;
    settingsOpener = null;
    if (returnTarget?.isConnected && !returnTarget.closest("[hidden]") && !returnTarget.matches(":disabled")) {
      returnTarget.focus({ preventScroll: true });
    }
    if (!el("readerView")?.hidden) {
      const returningFromPrint = readerPrintHandoff;
      readerPrintHandoff = false;
      if (!returningFromPrint) enterReadingFullscreen();
      if (!returnTarget?.isConnected || returnTarget.closest("[hidden]") || returnTarget.matches(":disabled")) {
        el("passageContent").focus({ preventScroll: true });
      }
    }
  });
  window.addEventListener("beforeprint", () => {
    if (el("readerView")?.hidden) return;
    readerPrintLayoutActive = true;
    if (preparedPrintSnapshot) {
      const printDocument = el("printDocument");
      if (printDocument && !printDocument.hidden && el("readerView")?.dataset.printPages === "true") return;
      preparedPrintSnapshot = null;
    }
    if (!preparedPrintSnapshot && ["section-range", "work"].includes(state.printSettings.scope)) {
      updatePrintCommentaryWarning("Printing stopped. Use the Reader’s Print / Save PDF control to fetch and verify the selected sections first.");
      el("readerView")?.removeAttribute("data-print-pages");
      return;
    }
    const entries = preparedPrintSnapshot?.entries || printSelectionEntries();
    const notes = preparedPrintSnapshot?.notes || state.commentary.notes;
    const rows = entries.map(entry => entry.row);
    const check = validatePrintLayout();
    updatePrintAlignmentWarning(false, rows);
    if (!preparedPrintSnapshot && state.commentary.selected.size && state.commentary.status !== "ready") {
      updatePrintCommentaryWarning("Printing stopped. Selected commentary is not loaded. Use the Reader’s Print / Save PDF control.");
      el("readerView")?.removeAttribute("data-print-pages");
    } else if (!check.error && !hasPrintAlignmentError(rows)) preparePrintDocument(entries, check.geometry, check.overrides, notes);
    else {
      updatePrintCommentaryWarning(check.error || "Printing stopped because Hebrew and transliteration are not paired one-to-one.");
      el("readerView")?.removeAttribute("data-print-pages");
    }
  });
  window.addEventListener("afterprint", () => {
    preparedPrintSnapshot = null;
    const alignmentWarning = el("printAlignmentWarning");
    if (alignmentWarning) {
      alignmentWarning.hidden = true;
      delete alignmentWarning.dataset.screenVisible;
    }
    el("readerView")?.removeAttribute("data-print-alignment-error");
    el("readerView")?.removeAttribute("data-print-commentary-error");
    el("readerView")?.removeAttribute("data-print-pages");
    updatePrintCommentaryWarning("");
    const printDocument = el("printDocument");
    if (printDocument) {
      printDocument.replaceChildren();
      printDocument.hidden = true;
      delete printDocument.dataset.printMeasuring;
    }
    clearPrintPageRule();
    if (readerPrintLayoutActive) {
      readerPrintLayoutActive = false;
      if (!el("readerView")?.hidden) renderPassage();
    }
    if (!el("readerView")?.hidden) enterReadingFullscreen();
  });
  document.addEventListener("keydown", event => {
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "p" && !el("readerView")?.hidden) {
      event.preventDefault();
      printPassage();
    }
    if (event.key === "/" && !event.ctrlKey && !event.metaKey && !["INPUT", "TEXTAREA"].includes(document.activeElement?.tagName)) {
      event.preventDefault();
      if (state.browserSessionActive && document.body.dataset.readerView !== "library") showLibraryHome();
      el("librarySearch").focus();
    }
    if (event.key === "ArrowLeft" && event.altKey && !el("readerView").hidden) openSection(state.activeSectionIndex - 1);
    if (event.key === "ArrowRight" && event.altKey && !el("readerView").hidden) openSection(state.activeSectionIndex + 1);
  });
  window.addEventListener("beforeinstallprompt", event => {
    event.preventDefault();
    state.installPrompt = event;
    el("installButton").hidden = !el("readerView")?.hidden;
  });
  el("installButton").addEventListener("click", async () => {
    if (!state.installPrompt) return;
    state.installPrompt.prompt();
    await state.installPrompt.userChoice;
    state.installPrompt = null;
    el("installButton").hidden = true;
  });
}

function setupPwa() {
  if ("serviceWorker" in navigator && (location.protocol === "https:" || location.hostname === "localhost")) {
    navigator.serviceWorker.register(new URL("./sw.js", location.href), { scope: "./" }).catch(() => showToast("The reader opened, but offline app-shell setup failed."));
  }
}

async function start() {
  const invitationFromLink = takeInvitationFromFragment();
  try {
    const saved = localStorage.getItem(API_ORIGIN_KEY);
    if (saved) state.apiOrigin = validateOrigin(saved);
  } catch { state.apiOrigin = location.origin; }
  let savedSize = NaN;
  try { savedSize = Number(localStorage.getItem(READER_SIZE_KEY)); } catch { /* Browser storage can be disabled. */ }
  if (Number.isFinite(savedSize) && savedSize >= .5 && savedSize <= 4) state.readerSize = savedSize;
  readDisplaySettings();
  readPrintSettings();
  bindEvents();
  applyReaderSettings();
  void syncScreenWakeLock();
  setupPwa();
  await bootstrap();
  if (invitationFromLink && !state.browserSessionActive) {
    el("invitePanel").hidden = false;
    el("invitationCode").value = invitationFromLink;
    await redeemInvitation(invitationFromLink);
  }
}

void start();
